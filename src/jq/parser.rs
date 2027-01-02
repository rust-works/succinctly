//! Parser for jq-like query expressions.
//!
//! Supports a subset of jq syntax:
//! - `.` - identity
//! - `.foo` - field access
//! - `.[0]` - array index
//! - `.[]` - iterate
//! - `.[2:5]` - slice
//! - `.foo.bar` - chained access
//! - `.foo?` - optional (returns null if missing)
//! - `.foo, .bar` - comma (multiple outputs)
//! - `[.foo, .bar]` - array construction
//! - `{foo: .bar}` - object construction
//! - `(.foo)` - parentheses for grouping
//! - `..` - recursive descent
//! - `null`, `true`, `false` - literals
//! - `"string"` - string literals
//! - `123`, `3.14` - number literals

#[cfg(not(test))]
use alloc::borrow::ToOwned;
#[cfg(not(test))]
use alloc::boxed::Box;
#[cfg(not(test))]
use alloc::format;
#[cfg(not(test))]
use alloc::string::{String, ToString};
#[cfg(not(test))]
use alloc::vec;
#[cfg(not(test))]
use alloc::vec::Vec;
use core::ops::Range;

#[cfg(not(test))]
use alloc::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use std::collections::{BTreeMap, BTreeSet};

use super::del_place::settle_dels;
use super::eval::{
    apply_compare_op, arith_combine, contains_retrying_pattern_bind, is_pure_navigation,
    needs_path_context, pattern_alternatives_var_names, try_compare_op, yields_at_most_one_value,
    yq_parse_int64, yq_settle_parent_steps, EvalError, EvalSemantics, JqSemantics, YqSemantics,
};
use super::eval_generic::{
    ireduce_node_read_tuple, strip_parens, yq_body_style, yq_has_flat_built_once_stage,
    yq_once_wrapper_body,
};
use super::expr::{
    ArithOp, ArithSettleMemo, AssignOp, Builtin, CompareOp, Expr, FormatType, FuncDefBound, Import,
    Include, Libm1, Libm2, Libm3, Literal, LoadKind, MergeFlags, MetaObject, MetaSlot, MetaValue,
    ModuleMeta, NumberKey, ObjectEntry, ObjectKey, Param, Pattern, PatternEntry, Program,
    SliceBoundKey, StringPart, TextCodec,
};
use super::value::{parse_i64_exact, parse_i64_or_f64_in, NumberRepr, OwnedValue};
use super::walk::{any_subexpr, map_subexprs};

mod reencode;
mod ref_binding;
pub use ref_binding::yq_binds_by_reference;

/// The builtins that answer from the *node* their input is, which a fold's loop variable loses:
/// the fold binds the element's value, and a value has no position, comments, style or anchor.
fn is_node_read(stage: &Expr) -> bool {
    matches!(
        stage,
        Expr::Builtin(
            Builtin::PathNoArg
                | Builtin::IsKey
                | Builtin::Key
                | Builtin::Parent
                | Builtin::ParentN(_)
                | Builtin::Line
                | Builtin::Column
                | Builtin::DocumentIndex
                | Builtin::FileIndex
                | Builtin::Filename
                | Builtin::Tag
                | Builtin::Anchor
                | Builtin::Alias
                | Builtin::Style
                | Builtin::Kind
                | Builtin::LineComment
                | Builtin::HeadComment
                | Builtin::FootComment
        )
    )
}

/// Collect every variable name bound anywhere inside `expr`, so [`bind_ireduce_node_reads`] can
/// detect rebinding of the loop variable and avoid hoisting stages that reference a variable bound
/// inside the update.
fn collect_bound_names(expr: &Expr, names: &mut BTreeSet<String>) {
    any_subexpr(expr, &mut |e| {
        match e {
            Expr::As { var, .. } => {
                names.insert(var.clone());
            }
            Expr::YqAsWithOuter(b) => {
                names.insert(b.var.clone());
            }
            Expr::AsPattern { patterns, .. }
            | Expr::Reduce { patterns, .. }
            | Expr::Foreach { patterns, .. } => {
                names.extend(pattern_alternatives_var_names(patterns));
            }
            Expr::FuncDef { params, .. } => {
                names.extend(params.iter().map(|p| p.name().to_owned()));
            }
            _ => {}
        }
        false
    });
}

/// Flatten nested pipes and parentheses in a yq `ireduce` update pipe while preserving 1-stage
/// dotless-bracket marker pipes ([`Expr::yq_dotless_bracket`]).
fn flatten_ireduce_pipe<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    match expr {
        Expr::Paren(inner) => flatten_ireduce_pipe(inner, out),
        Expr::Pipe(stages) if stages.len() > 1 => {
            for stage in stages {
                flatten_ireduce_pipe(stage, out);
            }
        }
        other => out.push(other),
    }
}

/// Whether `stage` in a `$name | ...` chain cannot be hoisted into `SRC | [., [READ]]`: it
/// references `$name` itself, a variable bound inside `update`, or a construct with side effects,
/// control flow, bindings, or unbounded iteration.
fn ireduce_stage_blocks_hoist(
    stage: &Expr,
    name: &str,
    bound_in_update: &BTreeSet<String>,
) -> bool {
    any_subexpr(stage, &mut |e| match e {
        Expr::Var(v) => v == name || bound_in_update.contains(v),
        Expr::Error(_)
        | Expr::Break(_)
        | Expr::FuncCall { .. }
        | Expr::DefCall { .. }
        | Expr::FuncDef { .. }
        | Expr::NamespacedCall { .. }
        | Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::MetaAssign { .. }
        | Expr::Reduce { .. }
        | Expr::Foreach { .. }
        | Expr::While { .. }
        | Expr::Until { .. }
        | Expr::Repeat(_)
        | Expr::As { .. }
        | Expr::AsPattern { .. }
        | Expr::YqAsWithOuter(_)
        | Expr::Builtin(
            Builtin::Halt
            | Builtin::HaltError
            | Builtin::HaltErrorCode(_)
            | Builtin::Debug
            | Builtin::DebugMsg(_)
            | Builtin::Stderr
            | Builtin::Input
            | Builtin::Inputs
            | Builtin::EnvObject(_)
            | Builtin::StrEnv(_)
            | Builtin::Load(_, _)
            | Builtin::EvalExpr(_, _)
            | Builtin::System(_, _),
        ) => true,
        _ => false,
    })
}

/// Index of the last hoistable stage in `tail` that reads a node, stopping before any stage that
/// blocks hoisting ([`ireduce_stage_blocks_hoist`]).
fn find_ireduce_read_end(
    tail: &[&Expr],
    name: &str,
    bound_in_update: &BTreeSet<String>,
) -> Option<usize> {
    let mut last_read: Option<usize> = None;
    for (offset, stage) in tail.iter().enumerate() {
        if ireduce_stage_blocks_hoist(stage, name, bound_in_update) {
            break;
        }
        if any_subexpr(stage, &mut is_node_read) {
            last_read = Some(offset);
        }
    }
    last_read
}

/// The variable that `read` is bound to, new for the first occurrence of a read.
fn ireduce_read_var(read: Expr, name: &str, reads: &mut Vec<(Expr, String)>) -> Expr {
    if let Some((_, bound)) = reads.iter().find(|(seen, _)| *seen == read) {
        return Expr::Var(bound.clone());
    }
    let bound = format!("{name}\u{1}{}", reads.len());
    reads.push((read, bound.clone()));
    Expr::Var(bound)
}

/// Whether an `ireduce` starts from no node of the document: a literal, `[]`, `{}`, or a union of
/// them (#10076).
fn ireduce_init_is_built(init: &Expr) -> bool {
    match init {
        Expr::Literal(_) => true,
        Expr::Paren(inner) => ireduce_init_is_built(inner),
        Expr::Array(inner) => matches!(inner.as_ref(), Expr::Comma(items) if items.is_empty()),
        Expr::Object(entries) => entries.is_empty(),
        Expr::Comma(items) => items.iter().all(ireduce_init_is_built),
        _ => false,
    }
}

/// Whether an `ireduce` update answers a value it builds, never a node of the document or its own
/// state written in place (#10076).
fn ireduce_update_builds(update: &Expr) -> bool {
    match update {
        Expr::Paren(inner) => ireduce_update_builds(inner),
        Expr::Pipe(stages) => stages.last().is_some_and(ireduce_update_builds),
        Expr::Comma(items) => items.iter().all(ireduce_update_builds),
        Expr::Literal(_)
        | Expr::StringInterpolation(_)
        | Expr::Array(_)
        | Expr::Object(_)
        | Expr::Arithmetic { .. }
        | Expr::Compare { .. } => true,
        text => text.is_yq_node_text(),
    }
}

/// Which text encoders right after the loop variable are taken at its node (#10076).
#[derive(Clone, Copy, PartialEq, Eq)]
enum IreduceTexts {
    /// None: the fold may stand for a node of the document.
    Left,
    /// `$name | to_yaml`.
    OfNode,
    /// That, and `$name.b | to_yaml` ([`ireduce_path_text`]).
    OfPath,
}

/// Whether `expr` evaluates every part of itself over its own context at each step, so taking a
/// `$name.b | to_yaml` of it before the fold raises no error the step would not (#10076). A pipe
/// reads variables in its first stage alone: a later one may run over an empty context, where
/// `$bound | .[]` yields nothing and yq's `$name` still answers.
fn ireduce_part_is_eager(expr: &Expr) -> bool {
    match expr {
        Expr::Identity | Expr::Literal(_) | Expr::Var(_) => true,
        Expr::Paren(inner) | Expr::Array(inner) => ireduce_part_is_eager(inner),
        Expr::Comma(items) => items.iter().all(ireduce_part_is_eager),
        Expr::Arithmetic {
            op: ArithOp::Add,
            left,
            right,
            ..
        } => ireduce_part_is_eager(left) && ireduce_part_is_eager(right),
        Expr::StringInterpolation(parts) => parts.iter().all(|part| match part {
            StringPart::Literal(_) => true,
            StringPart::Expr(slot) => ireduce_part_is_eager(slot),
        }),
        Expr::Object(entries) => entries.iter().all(|entry| {
            // A key that answers nothing leaves its value unevaluated; an interpolation is one.
            let key = match &entry.key {
                ObjectKey::Expr(key) => {
                    let key = strip_parens(key);
                    matches!(key, Expr::StringInterpolation(_)) && ireduce_part_is_eager(key)
                }
                ObjectKey::Literal(_) | ObjectKey::Bare => true,
            };
            key && ireduce_part_is_eager(&entry.value)
        }),
        Expr::Pipe(stages) => stages.split_first().is_some_and(|(head, rest)| {
            let mut flat: Vec<&Expr> = Vec::new();
            for stage in rest {
                flatten_ireduce_pipe(stage, &mut flat);
            }
            ireduce_part_is_eager(head)
                && flat.iter().all(|stage| {
                    is_ireduce_path_step(stage)
                        || stage.is_yq_node_text()
                        || matches!(
                            stage,
                            Expr::Builtin(
                                Builtin::Tag
                                    | Builtin::Length
                                    | Builtin::Upcase
                                    | Builtin::Downcase
                                    | Builtin::Trim
                            )
                        )
                })
        }),
        step => is_ireduce_path_step(step),
    }
}

/// Whether an `ireduce` update is `. + ...` with every part eager ([`ireduce_part_is_eager`]): its
/// state is then never empty, and neither is the context any part of it reads (#10076).
fn ireduce_update_extends_its_state(update: &Expr) -> bool {
    fn starts_at_state(expr: &Expr) -> bool {
        match expr {
            Expr::Paren(inner) => starts_at_state(inner),
            Expr::Arithmetic { left, .. } => starts_at_state(left),
            other => other.is_identity(),
        }
    }
    starts_at_state(update) && ireduce_part_is_eager(update)
}

/// A step of `$name.b`, `$name[0]` or `$name[]`, whose key is part of the program.
fn is_ireduce_path_step(stage: &Expr) -> bool {
    matches!(
        stage.yq_dotless_bracket().unwrap_or(stage),
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate
    )
}

/// The `PATH | to_yaml` right after a loop variable, as the READ that answers its texts, and the
/// number of stages it takes (#10076). It is `([] + [PATH | to_yaml]) | .[]`, because an operand of
/// `+` is where the update reads it: there an absent key yields nothing, and elsewhere `null`.
fn ireduce_path_text(tail: &[&Expr]) -> Option<(Expr, usize)> {
    let steps = tail
        .iter()
        .take_while(|stage| is_ireduce_path_step(stage))
        .count();
    let text = tail.get(steps).filter(|stage| stage.is_yq_node_text())?;
    if steps == 0 {
        return None;
    }
    let mut stages: Vec<Expr> = tail[..steps]
        .iter()
        .map(|stage| stage.yq_dotless_bracket().unwrap_or(stage).clone())
        .collect();
    stages.push((*text).clone());
    let texts = Expr::arithmetic(
        ArithOp::Add,
        Expr::Array(Box::new(Expr::Comma(Vec::new()))),
        Expr::Array(Box::new(Expr::pipe(stages))),
    );
    let read = Expr::pipe(vec![Expr::Paren(Box::new(texts)), Expr::Iterate]);
    Some((read, steps + 1))
}

/// Replace each `$name | ... | READ` chain in `update` with `$bound | .[]` (#6088, #9483), and each
/// `$name | to_yaml` ([`Expr::is_yq_node_text`]) with `$bound` alone (#10076).
///
/// The text is a plain `$bound` because yq answers `$name` over an empty context
/// (`select(false) | "\($x)"`), where a `.[]` stage would yield nothing. The text of a path under
/// it may be no text, so it is `$bound | .[]`, and is taken in no update that could meet one.
///
/// Captures up through the last hoistable node-reading stage ([`is_node_read`]) and appends the
/// chain to `reads` the first time it is met. A read that outputs nothing (`key` of a root) then
/// still outputs nothing in the update.
fn replace_node_reads(
    update: &Expr,
    name: &str,
    bound_in_update: &BTreeSet<String>,
    texts: IreduceTexts,
    reads: &mut Vec<(Expr, String)>,
) -> Expr {
    if let Expr::If {
        cond,
        then_branch,
        else_branch,
    } = update
    {
        // Skip the unreachable `then_branch` of a dead `; V` ireduce block (`parse_ireduce_update`),
        // so reads inside it are never hoisted into `SRC` (#9483).
        if matches!(cond.as_ref(), Expr::Literal(Literal::Bool(false))) {
            return Expr::If {
                cond: cond.clone(),
                then_branch: then_branch.clone(),
                else_branch: Box::new(replace_node_reads(
                    else_branch,
                    name,
                    bound_in_update,
                    texts,
                    reads,
                )),
            };
        }
    }
    if let Expr::Reduce {
        input,
        patterns,
        init,
        update: inner_update,
    } = update
    {
        // Preserve an already-rewritten inner `ireduce`'s `(SRC) | [., [READ], ...]` tuple so
        // flattening `input` cannot hoist the inner tuple into the outer fold (#9483).
        if let Some((inner_src, tuple)) = ireduce_node_read_tuple(input, patterns) {
            let replaced_src = replace_node_reads(inner_src, name, bound_in_update, texts, reads);
            let replaced_input =
                Expr::pipe(vec![Expr::Paren(Box::new(replaced_src)), tuple.clone()]);
            let replaced_init = replace_node_reads(init, name, bound_in_update, texts, reads);
            let rebinds = pattern_alternatives_var_names(patterns)
                .iter()
                .any(|bound| bound == name);
            let replaced_update = if rebinds {
                (**inner_update).clone()
            } else {
                replace_node_reads(inner_update, name, bound_in_update, texts, reads)
            };
            return Expr::Reduce {
                input: Box::new(replaced_input),
                patterns: patterns.clone(),
                init: Box::new(replaced_init),
                update: Box::new(replaced_update),
            };
        }
    }
    if let Expr::Pipe(stages) = update {
        if stages.len() > 1 {
            let mut flat: Vec<&Expr> = Vec::new();
            flatten_ireduce_pipe(update, &mut flat);
            let text_at = |at: usize| -> Option<&Expr> {
                flat.get(at)
                    .copied()
                    .filter(|e| texts != IreduceTexts::Left && e.is_yq_node_text())
            };
            // Only the head of a pipe: see `ireduce_part_is_eager`.
            let path_text = match flat[0] {
                Expr::Var(v) if v == name && texts == IreduceTexts::OfPath => {
                    ireduce_path_text(&flat[1..])
                }
                _ => None,
            };
            let has_read = flat.iter().enumerate().any(|(i, s)| {
                matches!(s, Expr::Var(v) if v == name)
                    && (find_ireduce_read_end(&flat[i + 1..], name, bound_in_update).is_some()
                        || text_at(i + 1).is_some()
                        || (i == 0 && path_text.is_some()))
            });
            if has_read {
                let mut out: Vec<Expr> = Vec::new();
                let mut i = 0;
                while i < flat.len() {
                    if let Expr::Var(var) = flat[i] {
                        if var == name {
                            if let Some(end_offset) =
                                find_ireduce_read_end(&flat[i + 1..], name, bound_in_update)
                            {
                                let end = i + 1 + end_offset;
                                let read_expr = Expr::pipe(
                                    flat[i + 1..=end].iter().copied().cloned().collect(),
                                );
                                out.push(ireduce_read_var(read_expr, name, reads));
                                out.push(Expr::Iterate);
                                i = end + 1;
                                continue;
                            }
                            if let Some(text) = text_at(i + 1) {
                                out.push(ireduce_read_var(text.clone(), name, reads));
                                i += 2;
                                continue;
                            }
                            if let (0, Some((read, taken))) = (i, &path_text) {
                                out.push(ireduce_read_var(read.clone(), name, reads));
                                out.push(Expr::Iterate);
                                i = taken + 1;
                                continue;
                            }
                        }
                    }
                    out.push(replace_node_reads(
                        flat[i],
                        name,
                        bound_in_update,
                        texts,
                        reads,
                    ));
                    i += 1;
                }
                return Expr::pipe(out);
            }
        }
    }
    map_subexprs(update, &mut |e| {
        replace_node_reads(e, name, bound_in_update, texts, reads)
    })
}

/// yq's `SRC as $v ireduce (INIT; UPDATE)` binds `$v` to the node `SRC` selected, so `$v | path`,
/// `$v | key`, `$v | parent | key`, `$v | line` and the rest answer from where that node sits
/// (#6088, #9483). The fold binds the element's value instead, and `path` of a value is `[]`.
///
/// Each such read chain is taken where the node is still in hand: `SRC | [., [READ], ...]` yields
/// the element and every read chain the update makes of it, each collected as `[READ]`, `$v` is
/// bound to the first and each read to its own variable, and the update's `$v | READ` becomes that
/// variable's `.[]`. A read that is the node's text (`$v | to_yaml`, `"\($v)"`) stands in the tuple
/// as it is, and its variable is that text (#10076). An update with no such read, a pattern that is
/// not a single `$v`, and an update that binds `$v` again anywhere are left as written.
///
/// The text is taken only where the fold's result is a value the fold builds: over a literal or
/// empty INIT, by an update that ends in one ([`ireduce_update_builds`]) and reads `$v` nowhere
/// else. The text of a path under it (`$v.b | to_yaml`) is taken where the update also extends its
/// state ([`ireduce_update_extends_its_state`]). Any other fold may stand for a node of the document
/// (the target of a write, a copy that keeps its comments), and the passes that follow that node
/// know it by the fold as written.
#[inline(never)] // one rare call site (`ireduce`): out of line, so it does not grow the parser's inlined body (#6088)
fn bind_ireduce_node_reads(
    source: Expr,
    patterns: Vec<Pattern>,
    init: &Expr,
    update: Expr,
) -> (Expr, Vec<Pattern>, Expr) {
    let [Pattern::Var(name)] = patterns.as_slice() else {
        return (source, patterns, update);
    };
    let mut bound_in_update = BTreeSet::new();
    collect_bound_names(&update, &mut bound_in_update);
    if bound_in_update.contains(name) {
        return (source, patterns, update);
    }
    let texts = if !(ireduce_init_is_built(init) && ireduce_update_builds(&update)) {
        IreduceTexts::Left
    } else if ireduce_update_extends_its_state(&update) {
        IreduceTexts::OfPath
    } else {
        IreduceTexts::OfNode
    };
    let mut reads: Vec<(Expr, String)> = Vec::new();
    let mut replaced = replace_node_reads(&update, name, &bound_in_update, texts, &mut reads);
    if texts != IreduceTexts::Left
        && any_subexpr(&replaced, &mut |e| matches!(e, Expr::Var(v) if v == name))
    {
        reads.clear();
        replaced = replace_node_reads(
            &update,
            name,
            &bound_in_update,
            IreduceTexts::Left,
            &mut reads,
        );
    }
    if reads.is_empty() {
        return (source, patterns, update);
    }
    let mut tuple = vec![Expr::Identity];
    tuple.extend(reads.iter().map(|(read, _)| {
        if read.is_yq_node_text() {
            read.clone()
        } else {
            Expr::Array(Box::new(read.clone()))
        }
    }));
    let source = Expr::pipe(vec![
        Expr::Paren(Box::new(source)),
        Expr::yq_ireduce_node_read_tuple_of(tuple),
    ]);
    let mut vars = vec![Pattern::Var(name.clone())];
    vars.extend(reads.into_iter().map(|(_, bound)| Pattern::Var(bound)));
    (source, vec![Pattern::Array(vars)], replaced)
}

/// Parser mode controls syntax differences between jq and yq.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ParserMode {
    /// Standard jq mode: `-` is subtraction, identifiers are alphanumeric + underscore
    #[default]
    Jq,
    /// yq mode: `-` allowed in identifiers (e.g., `.my-key`), matches yq behavior
    Yq,
}

/// Whether `c` is whitespace between two tokens of a program, in either mode (#5613, #5616).
/// jq 1.7.1's lexer skips only `[ \n\t]+`: CR, form feed, vertical tab, NBSP and U+2028 are
/// `INVALID_CHARACTER` (exit 3), so a CRLF program file is refused at its first `\r`. yq v4.53.3's
/// lexer takes the same three characters and refuses the rest with `invalid input text`.
fn is_program_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n')
}

/// Whether `text` is only whitespace (Go's `\s`, as [`Parser::skip_yq_space`] skips it) and `#`
/// comments, so a `;` before it is the last token before what follows (#8444).
fn is_yq_space_or_comments(mut text: &str) -> bool {
    loop {
        text = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
        let Some(comment) = text.strip_prefix('#') else {
            return text.is_empty();
        };
        text = comment.find('\n').map_or("", |at| &comment[at..]);
    }
}

/// `?` for the part of an object entry jq's parser recovers from (#7716): an error breaks out of
/// the block `$label` names with it, for [`Parser::recover_object_entry`], instead of returning.
macro_rules! entry_try {
    ($label:lifetime, $result:expr) => {
        match $result {
            Ok(value) => value,
            Err(error) => break $label Err(error),
        }
    };
}

/// Where [`Parser::recover_object_entry`] resumes an object construction (#7716).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryRecovery {
    /// At a `:`, whose value it has read: jq's `MkDictPair: error ':' ExpD`.
    Pair,
    /// Past a `,`, at the next entry: `MkDict: error ',' MkDict`.
    NextEntry,
    /// Past the `}`, with the object closed: `Term: '{' error '}'`.
    Closed,
}

/// What one of jq's tokens is to the recovery from a malformed object entry (#7716).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecoveryToken {
    Colon,
    Comma,
    CloseBrace,
    Other,
}

/// jq 1.7.1's lexer (`src/lexer.l`) over a program from a byte offset, for counting and placing
/// tokens the way bison sees them (#7716): it skips `[ \n\t]+` and `#` comments, and reads a
/// string as its own tokens (`"`, each run of text or of escapes, `"`), a number, an identifier
/// (with its `::` parts), a `.name`, a `$name` or an `@format` as one token, the multi-character
/// operators as one, and any other byte as one. `None` at the end of the text.
///
/// Like jq's lexer it keeps a stack of the brackets, strings and interpolations it is inside, which
/// decides what a closer is: one that matches the innermost bracket closes it (an interpolation's
/// `)` too), and any other is an invalid character, so a `}` is the object's only where it closes
/// a `{`.
#[derive(Clone)]
struct JqTokens<'a> {
    text: &'a [u8],
    at: usize,
    /// `(`, `[` or `{` for a bracket, `i` for an interpolation, `"` for a string's body.
    states: Vec<u8>,
}

impl<'a> JqTokens<'a> {
    /// The lexer at the start of `text`.
    fn new(text: &'a str) -> Self {
        Self {
            text: text.as_bytes(),
            at: 0,
            states: Vec::new(),
        }
    }

    /// Read on to the first token that starts at `at` or after it, and answer the fewest states
    /// the stack held on the way. A token pushes or pops at most one state, so the one read past
    /// `at` is undone by putting that one back.
    fn advance_to(&mut self, at: usize) -> usize {
        let mut fewest = self.states.len();
        loop {
            let (before, depth, top) = (self.at, self.states.len(), self.states.last().copied());
            match self.next() {
                Some((start, _, _)) if start < at => fewest = fewest.min(self.states.len()),
                _ => {
                    self.at = before;
                    self.states.truncate(depth);
                    if let (true, Some(top)) = (self.states.len() < depth, top) {
                        self.states.push(top);
                    }
                    return fewest;
                }
            }
        }
    }

    fn byte(&self, at: usize) -> Option<u8> {
        self.text.get(at).copied()
    }

    /// The end of the identifier starting at `at`, or `at` when none does.
    fn ident_end(&self, at: usize) -> usize {
        if !self
            .byte(at)
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        {
            return at;
        }
        let mut end = at + 1;
        while self
            .byte(end)
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            end += 1;
        }
        end
    }

    /// The end of a `(name::)*name` starting at `at`, or `at` when none does.
    fn qualified_end(&self, at: usize) -> usize {
        let mut end = self.ident_end(at);
        while end > at && self.text[end..].starts_with(b"::") {
            let next = self.ident_end(end + 2);
            if next == end + 2 {
                break;
            }
            end = next;
        }
        end
    }

    fn digits_end(&self, mut at: usize) -> usize {
        while self.byte(at).is_some_and(|b| b.is_ascii_digit()) {
            at += 1;
        }
        at
    }

    /// The token at `self.at` inside a string's body.
    fn string_token(&mut self) -> Option<(usize, usize, RecoveryToken)> {
        let start = self.at;
        match self.byte(start)? {
            b'"' => {
                self.states.pop();
                self.at = start + 1;
            }
            b'\\' if self.byte(start + 1) == Some(b'(') => {
                self.states.push(b'i');
                self.at = start + 2;
            }
            b'\\' => {
                let mut end = start;
                while self.byte(end) == Some(b'\\') {
                    match self.byte(end + 1) {
                        Some(b'(') | None => break,
                        Some(b'u') => {
                            end += 2;
                            let mut hex = 0;
                            while hex < 4
                                && self.byte(end).is_some_and(|b| b.is_ascii_alphanumeric())
                            {
                                end += 1;
                                hex += 1;
                            }
                        }
                        Some(_) => end += 2,
                    }
                }
                // A lone `\` at the end of the text is a character of its own.
                self.at = end.max(start + 1);
            }
            _ => {
                let mut end = start;
                while self.byte(end).is_some_and(|b| b != b'\\' && b != b'"') {
                    end += 1;
                }
                self.at = end;
            }
        }
        Some((start, self.at, RecoveryToken::Other))
    }
}

impl Iterator for JqTokens<'_> {
    /// The token's start and end, and what it is.
    type Item = (usize, usize, RecoveryToken);

    fn next(&mut self) -> Option<Self::Item> {
        if self.states.last() == Some(&b'"') {
            return self.string_token();
        }
        loop {
            match self.byte(self.at)? {
                b' ' | b'\n' | b'\t' => self.at += 1,
                b'#' => {
                    while self.byte(self.at).is_some_and(|b| b != b'\n') {
                        self.at += 1;
                    }
                }
                _ => break,
            }
        }
        let start = self.at;
        let rest = &self.text[start..];
        let first = rest[0];
        let mut kind = RecoveryToken::Other;
        let end = if ["?//", "//="]
            .iter()
            .any(|op| rest.starts_with(op.as_bytes()))
        {
            start + 3
        } else if [
            "!=", "==", "//", "|=", "+=", "-=", "*=", "/=", "%=", "<=", ">=", "..",
        ]
        .iter()
        .any(|op| rest.starts_with(op.as_bytes()))
        {
            start + 2
        } else if first == b'"' {
            self.states.push(b'"');
            start + 1
        } else if first.is_ascii_digit()
            || (first == b'.' && rest.get(1).is_some_and(u8::is_ascii_digit))
        {
            // `([0-9]+(\.[0-9]*)?|\.[0-9]+)([eE][+-]?[0-9]+)?`
            let mut end = self.digits_end(start);
            if self.byte(end) == Some(b'.') {
                end = self.digits_end(end + 1);
            }
            if matches!(self.byte(end), Some(b'e' | b'E')) {
                let sign = usize::from(matches!(self.byte(end + 1), Some(b'+' | b'-')));
                let digits = self.digits_end(end + 1 + sign);
                if digits > end + 1 + sign {
                    end = digits;
                }
            }
            end
        } else if first == b'.' || first == b'$' {
            // `.name` and `$name` (`$__loc__` too), else the byte alone.
            let name = if first == b'.' {
                self.ident_end(start + 1)
            } else {
                self.qualified_end(start + 1)
            };
            name.max(start + 1)
        } else if first == b'@' {
            let mut end = start + 1;
            while self
                .byte(end)
                .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                end += 1;
            }
            end
        } else if first.is_ascii_alphabetic() || first == b'_' {
            self.qualified_end(start)
        } else {
            kind = match first {
                b':' => RecoveryToken::Colon,
                b',' => RecoveryToken::Comma,
                b'(' | b'[' | b'{' => {
                    self.states.push(first);
                    RecoveryToken::Other
                }
                b')' | b']' | b'}' => {
                    let opener = match first {
                        b')' => b'(',
                        b']' => b'[',
                        _ => b'{',
                    };
                    match self.states.last() {
                        Some(&top) if top == opener || (top == b'i' && first == b')') => {
                            self.states.pop();
                            if first == b'}' {
                                RecoveryToken::CloseBrace
                            } else {
                                RecoveryToken::Other
                            }
                        }
                        _ => RecoveryToken::Other,
                    }
                }
                _ => RecoveryToken::Other,
            };
            start + 1
        };
        self.at = end;
        Some((start, end, kind))
    }
}

/// Error that occurs during parsing.
#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub message: String,
    pub position: usize,
}

impl ParseError {
    fn new(message: impl Into<String>, position: usize) -> Self {
        Self {
            message: message.into(),
            position,
        }
    }
}

impl core::fmt::Display for ParseError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "parse error at position {}: {}",
            self.position, self.message
        )
    }
}

/// The contents of an index bracket, before a target is attached.
///
/// A constant key (`[0]`, `["k"]`, `[1:3]`, `[]`) is a complete chain element on
/// its own. A computed key is not: `E[K]` evaluates `K` against the input to the
/// *whole* postfix chain, so it needs `E` as an explicit target rather than a
/// preceding position in a flat [`Expr::Pipe`]. Only the caller knows the chain,
/// hence this two-state return. See [`Expr::IndexExpr`].
enum Bracket {
    /// `[]`, `["k"]`, `[0]`, `[1:3]` — carries any `?` wrapper itself.
    Static(Expr),
    /// `[expr]` with a computed key; the caller supplies the target.
    Dynamic { key: Expr, optional: bool },
    /// `[start:end]` with at least one computed bound; the caller supplies
    /// the target. See [`Expr::SliceExpr`].
    DynamicSlice {
        start: Option<Expr>,
        end: Option<Expr>,
        optional: bool,
    },
}

/// What a quoted dotted step, `."key"`, names: see [`Parser::parse_path_step`].
enum PathStep {
    /// A string with no interpolation: a field of the target.
    Field(String),
    /// A string with `\(...)` interpolation: the key is computed against the chain's input.
    Computed(Expr),
}

/// Attach a parsed bracket to the postfix chain built so far.
///
/// A dynamic key captures the chain as its `target`, because the key is
/// evaluated against the chain's *input* — `.a[.k]` reads `.k` from the chain
/// input, not from `.a`. A dynamic slice bound is the same rule applied to
/// `.a[.k1:.k2]`.
///
/// yq evaluates a slice's bounds against the value being sliced instead (#8438): its
/// `TRAVERSE_ARRAY` hands each bound the traversed node as `.`, so `{a: [1,2,3]} |
/// .a[(length - 2):]` is `[2,3]` there, `.a[.k:]` raises `cannot index array with 'k'`, and a
/// bound that reads a variable sees the binding as jq's would. In yq mode the slice is therefore
/// a further stage of the chain, `E | .[start:end]`, whose bounds read that stage's input; a
/// computed index key keeps jq's rule in both modes (`.a[(.k)]` reads the root's `k` in yq too),
/// except that in yq a `.name` step before it starts the traversal it reads ([`push_bracket_from`]).
fn push_bracket(chain: &mut Vec<Expr>, bracket: Bracket, yq: bool) {
    let mut seq = 0;
    push_bracket_from(chain, 0, bracket, yq, &mut Vec::new(), &mut seq);
}

/// Prefix of the synthetic variable names [`yq_first_node_key`] binds the first node of a yq
/// fan-out to (#8439, #8491). Cannot be written in a filter, so it shadows no user variable.
const YQ_KEY_CONTEXT_PREFIX: &str = "%key context ";

/// Whether `var` is a synthetic first-node key-context variable created by `yq_first_node_key`
/// (#8439, #8491).
pub fn is_yq_key_context_var(var: &str) -> bool {
    var.starts_with(YQ_KEY_CONTEXT_PREFIX)
}

/// Whether `key` reads a node's position or cursor metadata (`key`, `path`, `parent`, `parent(n)`,
/// `line`, `anchor`, ...): binding the first node into a variable drops slice/cursor metadata, so
/// such keys stay per-node rather than taking [`yq_first_node_key`] (#8489, #8491).
fn yq_key_reads_node_metadata(key: &Expr) -> bool {
    any_subexpr(key, &mut is_node_read)
}

/// Error raised when a yq computed index key reads its input after a fan-out stage that cannot
/// safely run twice ([`yq_runs_twice`]).
fn yq_cannot_run_twice_error() -> Expr {
    Expr::Error(Some(Box::new(Expr::Literal(Literal::String(
        "succinctly yq: an index key after a stage that may answer several nodes reads \
         yq's first node, which this stage cannot be run again to find"
            .into(),
    )))))
}

/// The key of a yq traversal `P.f[K]` (or `P | .f[K]`, `P.[K]`) whose stages `P` may answer
/// several nodes (#8439, #8491). yq evaluates `.f` over the whole list `P` answers and reads `K`
/// over that list, read only, then takes the first node's keys and indexes every node's `.f` with
/// them: over `l: [{a: [1, 2], i: 1}, {a: [3, 4], i: 0}]`, `.l[].a[.i]`, `[.l[] | .a[.i]]` and
/// `.l | map(.a[.i])` all answer `2` and `4` in yq v4.53.3, and `.l[].a[.i] = 9` /
/// `(.l[] | .a[.i]) = 9` / `.l[] | .a[.i] |= 9` write both `a[1]`s. So the key is read over a
/// binding of `P`'s first node, `first(P) as $c | P | .f[$c | K]`, the binding pushed onto
/// `contexts`. Where `K` may see the field `.f` creates
/// ([`super::eval_generic::yq_key_may_see`]), the bound node has it too, as yq's read of `.f`
/// made it: `first((.f |= .)?, .)`.
///
/// yq reads `K` from every node of that list, though only the first node's keys are used, so an
/// error a later node's key raises is the traversal's (#9448): `(.t, .z) | .[.k]` fails where
/// `.z` is a list. The binding therefore runs `P | K | empty` ahead of `first(P)`
/// ([`yq_key_is_checked`]), and `P | .f | empty` ahead of that: yq reads the target from every node
/// before it reads the key.
///
/// `P` is run twice, so it must be one that can be ([`yq_runs_twice`]). Any other `P` that may fan
/// out (a call, `input`) refuses a key that reads its input, rather than reading it per node, which
/// would index each node with a key yq does not use. A `P` that answers one node at most, and a key
/// that reads no input, keep the key as it is.
fn yq_first_node_key(
    prefix: &[Expr],
    target: &Expr,
    key: Expr,
    contexts: &mut Vec<(String, Expr)>,
    next_var: &mut usize,
) -> Expr {
    if !yq_prefix_may_fan_out(prefix)
        || key.is_yq_wildcard_key()
        || yq_key_reads_node_metadata(&key)
        || super::eval_generic::yq_key_reads_no_input(&key)
    {
        return key;
    }
    if !prefix.iter().all(yq_runs_twice) {
        return yq_cannot_run_twice_error();
    }
    let field = match super::eval::unwrap_paren(target) {
        Expr::Field(name) => Some(name),
        Expr::Optional(inner) => match super::eval::unwrap_paren(inner) {
            Expr::Field(name) => Some(name),
            _ => None,
        },
        _ => None,
    };
    let created = field
        .filter(|name| super::eval_generic::yq_key_may_see(&key, name))
        .map(|name| {
            let create = Expr::Update {
                path: Box::new(Expr::Field(name.clone())),
                filter: Box::new(Expr::Identity),
            };
            Expr::FirstExpr(Box::new(Expr::Comma(vec![
                Expr::Optional(Box::new(create)),
                Expr::Identity,
            ])))
        });
    let mut branches = Vec::with_capacity(4);
    if yq_key_is_checked(&key) && yq_runs_twice(target) {
        let check = |read: &Expr, created: Option<&Expr>| {
            let mut stages = prefix.to_vec();
            stages.extend(created.cloned());
            stages.push(read.clone());
            stages.push(Expr::Builtin(Builtin::Empty));
            Expr::pipe(stages)
        };
        if !matches!(target, Expr::Identity) {
            branches.push(check(target, None));
        }
        branches.push(check(&key, created.as_ref()));
    }
    branches.push(Expr::pipe(prefix.to_vec()));
    if !prefix.iter().any(yq_may_answer_several) {
        // An index whose key names a member that is not there answers a `null` node in yq, and the
        // read-only run of a binding answers none (#9418): `.t[.new].l[.k // "p"] = 9` still adds.
        branches.push(Expr::Literal(Literal::Null));
    }
    let nodes = if branches.len() == 1 {
        branches.remove(0)
    } else {
        Expr::Comma(branches)
    };
    let mut first = Expr::FirstExpr(Box::new(nodes));
    if let Some(created) = created {
        first = Expr::pipe(vec![first, created]);
    }
    let var = if let Some((existing, _)) = contexts.iter().find(|(_, f)| *f == first) {
        existing.clone()
    } else {
        let id = *next_var;
        *next_var += 1;
        let var = format!("{YQ_KEY_CONTEXT_PREFIX}{id}");
        contexts.push((var.clone(), first));
        var
    };
    Expr::pipe(vec![Expr::Var(var), key])
}

/// Whether [`yq_first_node_key`] runs `key` from every node, for the error a later one raises
/// (#9448). Not a key with an effect, which must not run again, nor one holding a key-context
/// binding of its own: it would be copied at each level of such nesting.
fn yq_key_is_checked(key: &Expr) -> bool {
    yq_runs_twice(key)
        && !any_subexpr(
            key,
            &mut |e| matches!(e, Expr::As { var, .. } if is_yq_key_context_var(var)),
        )
}

/// The stages of the `| empty` check branches [`yq_first_node_key`] puts ahead of the nodes, and
/// the branches after them, if `nodes` is a union that starts with a check.
fn yq_split_key_checks(nodes: &Expr) -> Option<(Vec<&[Expr]>, &[Expr])> {
    let Expr::Comma(branches) = nodes else {
        return None;
    };
    let checks: Vec<&[Expr]> = branches[..branches.len().saturating_sub(1)]
        .iter()
        .map_while(|branch| match branch {
            Expr::Pipe(stages) if matches!(stages.last(), Some(Expr::Builtin(Builtin::Empty))) => {
                Some(&stages[..])
            }
            _ => None,
        })
        .collect();
    let rest = &branches[checks.len()..];
    (!checks.is_empty()).then_some((checks, rest))
}

/// Prepend an outer fan-out `prefix` inside a synthetic key-context initializer built by
/// [`yq_first_node_key`] (#8491): `first(Q)` becomes `first(P | Q)`, and `first(Q) | created`
/// becomes `first(P | Q) | created`. A key check ([`yq_split_key_checks`]) gets `P` of its own, to
/// run for every node of it: `first((P | check), (P | Q))`.
fn yq_prepend_prefix_to_first(prefix: &[Expr], first: Expr) -> Expr {
    match first {
        Expr::FirstExpr(inner) => {
            if let Some((checks, rest)) = yq_split_key_checks(&inner) {
                let prefixed = |tail: &[Expr]| {
                    let mut stages = prefix.to_vec();
                    stages.extend_from_slice(tail);
                    Expr::pipe(stages)
                };
                let mut branches: Vec<Expr> = checks.into_iter().map(prefixed).collect();
                branches.push(prefixed(&[match rest {
                    [only] => only.clone(),
                    _ => Expr::Comma(rest.to_vec()),
                }]));
                return Expr::FirstExpr(Box::new(Expr::Comma(branches)));
            }
            let mut combined = prefix.to_vec();
            combined.push(*inner);
            Expr::FirstExpr(Box::new(Expr::pipe(combined)))
        }
        Expr::Pipe(stages) if matches!(stages.first(), Some(Expr::FirstExpr(_))) => {
            let mut list = stages.into_vec();
            let head = core::mem::replace(&mut list[0], Expr::Identity);
            list[0] = yq_prepend_prefix_to_first(prefix, head);
            Expr::pipe(list)
        }
        other => {
            let mut combined = prefix.to_vec();
            combined.push(other);
            Expr::FirstExpr(Box::new(Expr::pipe(combined)))
        }
    }
}

/// Replace any computed index key bound to `var` (`$var | K`) with [`yq_cannot_run_twice_error`]
/// when hoisting a synthetic key-context binding over a non-rerunnable outer prefix (#8491).
fn yq_fail_key_context_var(expr: Expr, var: &str) -> Expr {
    match expr {
        Expr::IndexExpr { target, key } => {
            let target = yq_fail_key_context_var(*target, var);
            let matches_var = matches!(
                key.as_ref(),
                Expr::Pipe(stages) if matches!(stages.first(), Some(Expr::Var(v)) if v == var)
            );
            let key = if matches_var {
                yq_cannot_run_twice_error()
            } else {
                *key
            };
            Expr::index_by(target, key)
        }
        Expr::Paren(inner) => Expr::Paren(Box::new(yq_fail_key_context_var(*inner, var))),
        Expr::Optional(inner) => Expr::Optional(Box::new(yq_fail_key_context_var(*inner, var))),
        Expr::Comma(branches) => Expr::Comma(
            branches
                .into_iter()
                .map(|b| yq_fail_key_context_var(b, var))
                .collect(),
        ),
        Expr::Pipe(stages) => Expr::Pipe(
            stages
                .into_iter()
                .map(|s| yq_fail_key_context_var(s, var))
                .collect::<Vec<_>>()
                .into(),
        ),
        Expr::Update { path, filter } => Expr::Update {
            path: Box::new(yq_fail_key_context_var(*path, var)),
            filter,
        },
        Expr::CompoundAssign { op, path, value } => Expr::CompoundAssign {
            op,
            path: Box::new(yq_fail_key_context_var(*path, var)),
            value,
        },
        Expr::MetaAssign {
            target,
            slot,
            value,
            is_update,
        } if slot != MetaSlot::KeyName || is_update => Expr::MetaAssign {
            target: Box::new(yq_fail_key_context_var(*target, var)),
            slot,
            value,
            is_update,
        },
        Expr::Builtin(Builtin::Del(path)) => {
            Expr::Builtin(Builtin::Del(Box::new(yq_fail_key_context_var(*path, var))))
        }
        Expr::Builtin(Builtin::WithDtf(layout, body)) => Expr::Builtin(Builtin::WithDtf(
            layout,
            Box::new(yq_fail_key_context_var(*body, var)),
        )),
        Expr::As {
            expr,
            var: inner_var,
            body,
        } => Expr::As {
            expr,
            var: inner_var,
            body: Box::new(yq_fail_key_context_var(*body, var)),
        },
        other => other,
    }
}

/// Whether `expr` contains a computed index key (or a synthetic first-node key binding from an
/// inner traversal/pipe) in a position that receives the whole context list in yq (#8491): direct
/// traversals, nested pipes, parentheses, `?`, `,`, `with_dtf`, `del(...)`, and the target path of
/// `|=`, compound assignments (`+=`, `-=`, `*=`), `with`, and metadata assignments. Plain `=`,
/// `select`, binary operators, constructions, `as`, `map`, and `map_values` iterate per candidate
/// in yq and stop list propagation.
fn yq_stage_has_list_key(expr: &Expr) -> bool {
    match expr {
        Expr::IndexExpr { target, key } => {
            (!key.is_yq_wildcard_key()
                && !yq_key_reads_node_metadata(key)
                && !super::eval_generic::yq_key_reads_no_input(key))
                || yq_stage_has_list_key(target)
        }
        Expr::Paren(inner) | Expr::Optional(inner) => yq_stage_has_list_key(inner),
        Expr::Comma(branches) => branches.iter().any(yq_stage_has_list_key),
        Expr::Pipe(stages) => stages.iter().any(yq_stage_has_list_key),
        Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::Builtin(Builtin::Del(path) | Builtin::WithDtf(_, path)) => {
            yq_stage_has_list_key(path)
        }
        Expr::MetaAssign {
            target: path,
            slot,
            is_update,
            ..
        } if *slot != MetaSlot::KeyName || *is_update => yq_stage_has_list_key(path),
        Expr::As { var, .. } if var.starts_with(YQ_KEY_CONTEXT_PREFIX) => true,
        _ => false,
    }
}

/// Peel outer synthetic `%key context` bindings from `expr` (looking through `Expr::Paren`, not
/// `Expr::Optional`) into `contexts` in outermost-first order (#8491).
///
/// Used on `stages[0]` of [`yq_first_node_pipe`] so any later stage's `first(prefix)` references
/// the already-bound variable rather than trapping a nested `As { expr: first(...) }` inside
/// `first(...)` where an enclosing fan-out could not hoist it.
fn yq_peel_key_context_as(expr: Expr, contexts: &mut Vec<(String, Expr)>) -> Expr {
    match expr {
        Expr::As { expr, var, body } if var.starts_with(YQ_KEY_CONTEXT_PREFIX) => {
            contexts.push((var, *expr));
            yq_peel_key_context_as(*body, contexts)
        }
        Expr::Paren(inner) => Expr::Paren(Box::new(yq_peel_key_context_as(*inner, contexts))),
        other => other,
    }
}

/// Advance the accumulated pipe `prefix` by `stage`, resetting `prefix` whenever `stage` contains
/// a flat once-stage (`$v`, `env(X)`, `strenv(X)`, `now`, including wrapped forms like `(. | $v)`
/// or `with_dtf("2006"; . | $v)`) since [`yq_var_stage_once`] discards everything ahead of it
/// (#8491).
fn yq_advance_pipe_prefix(prefix: &mut Vec<Expr>, stage: &Expr, env_args_pseudo: bool) {
    if !has_flat_once_stage(stage, env_args_pseudo) {
        prefix.push(stage.clone());
        return;
    }
    let mut flat = Vec::new();
    yq_splice_stage(stage, &mut flat);
    if let Some(at) = flat.iter().rposition(|s| {
        yq_stage_head_once(s, env_args_pseudo) || yq_once_wrapper_splits(s, env_args_pseudo)
    }) {
        prefix.clear();
        if let Some((_, after)) = yq_once_wrapper_split(&flat[at], env_args_pseudo) {
            prefix.push(after);
        } else {
            prefix.push(flat[at].clone());
        }
        prefix.extend_from_slice(&flat[at + 1..]);
    } else {
        prefix.push(stage.clone());
    }
}

/// Rewrite computed index keys inside `stage` (which receives the whole context list produced by
/// `prefix`) to read `prefix`'s first node, and hoist any synthetic `%key context` bindings built
/// inside `stage` (e.g. `.[] | .l[].a[.i]`) up into `contexts` with `prefix` prepended (#8491).
///
/// Only traverses operators that pass the whole context list in yq v4.53.3: `IndexExpr` (other
/// than synthetic wildcard field steps), parens, `?`, `,`, `|`, `with_dtf`, `del(...)`, and the
/// target path of `|=`, compound assignments, `with` (desugared to `Update`), and non-`key` or
/// `|=` metadata assignments. Plain `=`, `(.x | key) = ...`, `select`, binary ops, constructions,
/// `as`, `map`, and `map_values` run per candidate in yq and stop here.
fn yq_bind_stage_keys(
    stage: Expr,
    prefix: &[Expr],
    contexts: &mut Vec<(String, Expr)>,
    next_var: &mut usize,
    env_args_pseudo: bool,
) -> Expr {
    match stage {
        Expr::IndexExpr { target, key } => {
            let target = yq_bind_stage_keys(*target, prefix, contexts, next_var, env_args_pseudo);
            let key = if key.is_yq_wildcard_key() || yq_key_reads_node_metadata(&key) {
                *key
            } else {
                yq_first_node_key(prefix, &target, *key, contexts, next_var)
            };
            Expr::index_by(target, key)
        }
        Expr::Paren(inner) => Expr::Paren(Box::new(yq_bind_stage_keys(
            *inner,
            prefix,
            contexts,
            next_var,
            env_args_pseudo,
        ))),
        Expr::Optional(inner) => Expr::Optional(Box::new(yq_bind_stage_keys(
            *inner,
            prefix,
            contexts,
            next_var,
            env_args_pseudo,
        ))),
        Expr::Comma(branches) => Expr::Comma(
            branches
                .into_iter()
                .map(|b| yq_bind_stage_keys(b, prefix, contexts, next_var, env_args_pseudo))
                .collect(),
        ),
        Expr::Pipe(inner_stages) => {
            let mut sub_prefix = prefix.to_vec();
            let mut out = Vec::with_capacity(inner_stages.len());
            for s in inner_stages {
                let s = if yq_prefix_may_fan_out(&sub_prefix) && yq_stage_has_list_key(&s) {
                    yq_bind_stage_keys(s, &sub_prefix, contexts, next_var, env_args_pseudo)
                } else {
                    s
                };
                yq_advance_pipe_prefix(&mut sub_prefix, &s, env_args_pseudo);
                out.push(s);
            }
            // Preserve 1-stage `Expr::Pipe` sentinels such as `yq_dotless_bracket_of` (#8053).
            Expr::Pipe(out.into())
        }
        Expr::Update { path, filter } => Expr::Update {
            path: Box::new(yq_bind_stage_keys(
                *path,
                prefix,
                contexts,
                next_var,
                env_args_pseudo,
            )),
            filter,
        },
        Expr::CompoundAssign { op, path, value } => Expr::CompoundAssign {
            op,
            path: Box::new(yq_bind_stage_keys(
                *path,
                prefix,
                contexts,
                next_var,
                env_args_pseudo,
            )),
            value,
        },
        Expr::MetaAssign {
            target,
            slot,
            value,
            is_update,
        } if slot != MetaSlot::KeyName || is_update => Expr::MetaAssign {
            target: Box::new(yq_bind_stage_keys(
                *target,
                prefix,
                contexts,
                next_var,
                env_args_pseudo,
            )),
            slot,
            value,
            is_update,
        },
        Expr::Builtin(Builtin::Del(path)) => Expr::Builtin(Builtin::Del(Box::new(
            yq_bind_stage_keys(*path, prefix, contexts, next_var, env_args_pseudo),
        ))),
        Expr::Builtin(Builtin::WithDtf(layout, body)) => Expr::Builtin(Builtin::WithDtf(
            layout,
            Box::new(yq_bind_stage_keys(
                *body,
                prefix,
                contexts,
                next_var,
                env_args_pseudo,
            )),
        )),
        Expr::As { expr, var, body } if var.starts_with(YQ_KEY_CONTEXT_PREFIX) => {
            if !prefix.iter().all(yq_runs_twice) {
                let body = yq_bind_stage_keys(*body, prefix, contexts, next_var, env_args_pseudo);
                return yq_fail_key_context_var(body, &var);
            }
            let first = yq_prepend_prefix_to_first(prefix, *expr);
            contexts.push((var, first));
            yq_bind_stage_keys(*body, prefix, contexts, next_var, env_args_pseudo)
        }
        other => other,
    }
}

/// Bind computed index keys across the stages of an explicit yq pipe (or `map`'s `[.[] | body]`
/// pipe) whenever an earlier stage may answer several nodes (#8491).
///
/// Single-output prefixes (`.x | .a[.i]`) leave `stages` and `contexts` untouched with zero
/// overhead. A flat once-stage (`$v`, `(. | $v)`, `with_dtf("2006"; . | $v)`, `env(X)`, `now`)
/// resets the accumulated prefix since [`yq_var_stage_once`] discards the incoming list ahead of
/// it. Any outer `%key context` bindings on `stages[0]` are peeled into `contexts` first so later
/// stages' `first(prefix)` references them rather than trapping them inside `first(...)`.
fn yq_first_node_pipe(
    stages: &mut [Expr],
    contexts: &mut Vec<(String, Expr)>,
    next_var: &mut usize,
    env_args_pseudo: bool,
    var_stage_once: bool,
) {
    if stages.len() < 2 {
        return;
    }
    let head = core::mem::replace(&mut stages[0], Expr::Identity);
    stages[0] = yq_peel_key_context_as(head, contexts);
    let mut prefix = Vec::with_capacity(stages.len());
    yq_advance_pipe_prefix(&mut prefix, &stages[0], env_args_pseudo);
    for stage in &mut stages[1..] {
        if yq_prefix_may_fan_out(&prefix)
            && yq_stage_has_list_key(stage)
            && !(var_stage_once && yq_stage_head_once(stage, env_args_pseudo))
        {
            let taken = core::mem::replace(stage, Expr::Identity);
            *stage = yq_bind_stage_keys(taken, &prefix, contexts, next_var, env_args_pseudo);
        }
        yq_advance_pipe_prefix(&mut prefix, stage, env_args_pseudo);
    }
}

/// Whether a stage of a yq traversal's prefix may answer more than one node
/// ([`yq_first_node_key`]): an iteration, a recursive descent, a union, a call or a generator
/// anywhere in it, except inside a collect, a `map`/`map_values` or a fold, which answer one value
/// whatever they collect (`[.x, .v][1]` is one node).
fn yq_may_answer_several(stage: &Expr) -> bool {
    use super::walk::{search_subexpr, Visit};
    search_subexpr(stage, &mut |e: &Expr| match e {
        Expr::Array(_)
        | Expr::Reduce { .. }
        | Expr::FirstExpr(_)
        | Expr::LastExpr(_)
        | Expr::Builtin(Builtin::Map(_) | Builtin::MapValues(_)) => Visit::Skip,
        Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys
        | Expr::Comma(_)
        | Expr::FuncCall { .. }
        | Expr::Foreach { .. }
        | Expr::Limit { .. }
        | Expr::Until { .. }
        | Expr::While { .. }
        | Expr::Repeat(_)
        | Expr::Range { .. }
        | Expr::Builtin(
            Builtin::Recurse
            | Builtin::RecurseF(_)
            | Builtin::RecurseCond(..)
            | Builtin::RecurseDown
            | Builtin::Paths
            | Builtin::PathsFilter(_)
            | Builtin::LeafPaths
            | Builtin::Inputs
            | Builtin::Limit(..)
            | Builtin::Scan(_)
            | Builtin::ScanFlags(..)
            | Builtin::Splits(_)
            | Builtin::SplitsFlags(..),
        ) => Visit::Found,
        _ => Visit::Descend,
    })
}

/// Whether the stages before a computed index may hand it several nodes, so that its key is read
/// over the first of them ([`yq_first_node_key`]).
///
/// An index is one such stage where its key may find nothing: yq reads every child then (#9418), so
/// `.t[.zz] | .l[.k]` takes `.k` from `t`'s first child. Which it does is known only over a
/// document, so this counts only where the stages can run twice: the usual answer is one node,
/// which reads the same either way, and must not be refused ([`yq_cannot_run_twice_error`]). Nor
/// where one of them climbs (`(.t.a | parent)[.w] | .l[.k]`, `.t | .[(parent | .w)] | .l[.k]`): a
/// `del` cannot name a target through the binding there.
fn yq_prefix_may_fan_out(prefix: &[Expr]) -> bool {
    prefix.iter().any(yq_may_answer_several)
        || (prefix.iter().any(yq_index_key_may_be_empty)
            && prefix.iter().all(yq_runs_twice)
            && !prefix.iter().any(yq_climbs))
}

/// Whether `stage` climbs to a `parent`, in an index key too.
fn yq_climbs(stage: &Expr) -> bool {
    crate::jq::walk::any_subexpr(stage, &mut |e| {
        matches!(e, Expr::Builtin(Builtin::Parent | Builtin::ParentN(_)))
    })
}

/// Whether `stage` is a traversal holding a computed index whose key may yield nothing.
fn yq_index_key_may_be_empty(stage: &Expr) -> bool {
    match stage {
        Expr::IndexExpr { target, key } => {
            (!key.is_yq_wildcard_key() && !super::eval_generic::yq_key_reads_no_input(key))
                || yq_index_key_may_be_empty(target)
        }
        Expr::Paren(inner) | Expr::Optional(inner) => yq_index_key_may_be_empty(inner),
        Expr::Pipe(stages) => stages.iter().any(yq_index_key_may_be_empty),
        _ => false,
    }
}

/// Whether a stage of a yq traversal's prefix can be run a second time to the same answer, with
/// no effect ([`yq_first_node_key`]): nothing under it reads input, writes outside the value, calls
/// a function or reads the clock ([`crate::jq::eval::has_no_effect`]).
fn yq_runs_twice(stage: &Expr) -> bool {
    crate::jq::eval::has_no_effect(stage)
        && !crate::jq::walk::any_subexpr(stage, &mut |e| {
            matches!(e, Expr::Builtin(Builtin::Now | Builtin::InputFilename))
        })
}

/// [`push_bracket`], with a computed key's target only the chain from `from` on: the stages before
/// it stay stages of the pipe, so the key reads their output. yq's lexer joins a `.name` step (and a
/// `.[`) to what precedes it with its `.` operator, which binds looser than a bracket's traversal,
/// so in `.x.a[K]` the traversal is `.a[K]` over `.x`'s output and `K` reads `.x` (#8439): over
/// `{x: {a: [5, 6], i: 1}, i: 0}`, `.x.a[.i]` is `6` in yq v4.53.3. jq reads `K` from the chain's
/// input, so jq mode always passes `from` 0.
///
/// When the stages before `from` may answer several nodes, yq reads `K` once, over the first of
/// them, and indexes every node with its keys ([`yq_first_node_key`]); `contexts` collects the
/// bindings that reading needs, for the caller to wrap the finished chain in.
fn push_bracket_from(
    chain: &mut Vec<Expr>,
    from: usize,
    bracket: Bracket,
    yq: bool,
    contexts: &mut Vec<(String, Expr)>,
    next_var: &mut usize,
) {
    match bracket {
        Bracket::Static(expr) => chain.push(expr),
        Bracket::Dynamic { key, optional } => {
            // A key that reads no input reads the same over any context, so on ordinary paths
            // (`.a.b[$i]`) it keeps the whole chain as its target, as main did: no pipe stage per
            // traversal. After a `.` step on a re-emitting/once head (`$y.[$i]`, `$y.b[$i]`,
            // `{"a": 1}.[$k]`, `{"a": [10, 20]}.a[$i]`, #8933), keep `from` so the dotted
            // traversal stays distinct from a dotless bracket and runs over the head's output.
            let keep_from = from > 0 && chain.first().is_some_and(yq_marks_dotless_brackets_after);
            let from = if yq && !keep_from && crate::jq::eval_generic::yq_key_reads_no_input(&key) {
                0
            } else {
                from.min(chain.len())
            };
            let target = match chain.len() - from {
                0 => Expr::Identity,
                _ => Expr::pipe(chain.drain(from..).collect()),
            };
            let key = if yq && from > 0 {
                yq_first_node_key(&chain[..from], &target, key, contexts, next_var)
            } else {
                key
            };
            let node = Expr::index_by(target, key);
            chain.push(if optional { node.optional() } else { node });
        }
        Bracket::DynamicSlice {
            start,
            end,
            optional,
        } if yq => {
            let node = Expr::slice_by(Expr::Identity, start, end);
            chain.push(if optional { node.optional() } else { node });
        }
        Bracket::DynamicSlice {
            start,
            end,
            optional,
        } => {
            let target = Expr::pipe(core::mem::take(chain));
            let node = Expr::slice_by(target, start, end);
            chain.push(if optional { node.optional() } else { node });
        }
    }
}

/// Adds `stage` to the stages of a pipe. In yq mode a postfix chain holding a computed-bound slice
/// ([`push_bracket`], #8438) is spliced in stage by stage, so `.a[$i:] | length` is the pipe
/// `.a | .[$i:] | length`, as its spelled-out form is. Then a write through a variable's slice
/// (`($v[$i:] | .[0]) = 1`) and a `parent` below the slice's elements resolve as yq's do, which
/// the chain nested as one stage did not. The read after the slice stage is fused there
/// (`fold_pipe_stages`), so it does not build the slice.
fn push_pipe_stage(stages: &mut Vec<Expr>, stage: Expr, yq: bool) {
    match stage {
        Expr::Pipe(chain) if yq && chain.iter().any(Expr::is_yq_bound_slice_stage) => {
            stages.extend(chain.iter().cloned());
        }
        stage => stages.push(stage),
    }
}

/// Whether `expr` (inside parentheses) starts with a variable or `env`/`strenv` once-head
/// (`$y`, `$y.b`, `$y | .b`, `$y[0]`, `$y[$i]`, `env(X)[0]`, #8933), so an outer dotless bracket
/// written right after the closing `)` is a dotless traversal over that once-headed target.
fn yq_is_once_paren_target(expr: &Expr) -> bool {
    if let Some(target) = yq_dotless_index_target(expr) {
        return yq_is_once_paren_target(target);
    }
    match expr {
        Expr::Paren(inner) => yq_is_once_paren_target(inner),
        Expr::Var(_) | Expr::Builtin(Builtin::EnvObject(_) | Builtin::StrEnv(_)) => true,
        Expr::Pipe(stages) => stages.first().is_some_and(yq_is_once_paren_target),
        _ => false,
    }
}

/// Whether the brackets written right after `term` are marked as yq's dotless traversal (#8053,
/// #8933, [`Expr::yq_dotless_bracket_of`], [`Expr::yq_dotless_index_expr_of`]): after a
/// collection, an object, a variable, `env`/`strenv`, or parentheses around a literal, a union, a
/// binding, a collection, an object, a variable, or a once-headed pipe/traversal (`($y.b)[.x]`,
/// `($y | .b)[-5]`, `($y[0])[0]`). Not after a path or a call, which never re-emit over an empty
/// context, nor after an arbitrary pipe in parentheses (`(select(false) | $y)[0]`).
fn yq_marks_dotless_brackets_after(term: &Expr) -> bool {
    let mut inner = term;
    while let Expr::Paren(paren) = inner {
        inner = paren;
    }
    match inner {
        Expr::Array(_)
        | Expr::Object(_)
        | Expr::Var(_)
        | Expr::Builtin(Builtin::EnvObject(_) | Builtin::StrEnv(_)) => true,
        Expr::Literal(_) | Expr::Comma(_) | Expr::As { .. } => !core::ptr::eq(inner, term),
        Expr::Pipe(_) if !core::ptr::eq(inner, term) => yq_is_once_paren_target(inner),
        _ => false,
    }
}

/// Keeps the pattern of a regex call, or the zone of a `tz`, that a bracket follows (`test("[")[0]`)
/// from being read as a literal by the empty-stage rule (#10283, #10290).
///
/// yq's lexer joins such a bracket to the call's argument, so over an empty context the pattern is
/// empty and nothing is refused, and `tz("XUTC")[1:4]` loads `UTC`. A bracket after `eval(..)` is a
/// step of its own. `. | E` answers what `E` does. Of two arguments yq reads neither there, so an
/// `error` or an environment read is hidden too (#10297): `split(env(X))[0]` raises over an empty
/// context, `sub(env(X); "x")[0]` does not.
fn yq_hide_bracketed_argument(call: &mut Expr) {
    let (re, other) = match call {
        Expr::Builtin(
            Builtin::Test(re) | Builtin::Match(re) | Builtin::Capture(re) | Builtin::Tz(re),
        ) => (re, None),
        Expr::Builtin(
            Builtin::TestFlags(re, other)
            | Builtin::MatchFlags(re, other)
            | Builtin::CaptureFlags(re, other)
            | Builtin::Sub(re, other)
            | Builtin::SubFlags(re, other, _),
        ) => (re, Some(other)),
        _ => return,
    };
    let hide = |arg: &mut Expr| {
        let hidden = core::mem::replace(arg, Expr::Identity);
        *arg = Expr::pipe(vec![Expr::Identity, hidden]);
    };
    if matches!(
        crate::jq::eval::unwrap_paren(re),
        Expr::Literal(_) | Expr::Var(_)
    ) {
        hide(re);
    }
    if let Some(other) = other {
        for arg in [re, other] {
            if matches!(
                crate::jq::eval::unwrap_paren(arg),
                Expr::Error(_) | Expr::Builtin(Builtin::EnvObject(_) | Builtin::StrEnv(_))
            ) {
                hide(arg);
            }
        }
    }
}

/// Whether `path` is only `.`, field, index, slice and `[]` steps.
fn is_plain_path(path: &Expr) -> bool {
    match path {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate => true,
        Expr::Optional(inner) => is_plain_path(inner),
        Expr::Pipe(stages) => stages.iter().all(is_plain_path),
        _ => false,
    }
}

/// Whether a path of plain steps (`.a`, `.b[]`, `.["k"]`) names only nodes below its input: `false`
/// for `.` and for a bare slice, which yq deletes as the node it slices. `None` for any other path.
fn yq_plain_path_below_input(path: &Expr) -> Option<bool> {
    match path {
        Expr::Identity | Expr::Slice { .. } => Some(false),
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => Some(true),
        Expr::IndexExpr { target, key } if matches!(**key, Expr::Literal(_)) => {
            yq_plain_path_below_input(target).map(|_| true)
        }
        Expr::Optional(inner) => yq_plain_path_below_input(inner),
        Expr::Pipe(stages) => stages.iter().try_fold(false, |below, stage| {
            Some(yq_plain_path_below_input(stage)? || below)
        }),
        _ => None,
    }
}

/// What [`Parser::skip_yq_literal`] read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum YqLiteral {
    Null,
    Scalar,
    Collection,
}

/// Whether a static bracket is `[]` or `[]?`, which yq's dotless traversal already splats (#8053).
fn yq_bracket_iterates(bracket: &Expr) -> bool {
    match bracket {
        Expr::Optional(inner) => yq_bracket_iterates(inner),
        other => matches!(other, Expr::Iterate),
    }
}

/// Maximum recursion depth for a single `Pattern` AST (`as $pattern`
/// destructuring, including `?//` alternative patterns). Exceeding it
/// returns a clean [`ParseError`] instead of recursing further -- deeply
/// nested pattern syntax (`{a: {a: {a: ...}}}`) is reachable from query
/// text alone, with no input document needed, so an unguarded recursion is
/// a process-abort hazard fully within a client's control (#1240). `Pattern`
/// is exclusively constructed by [`Parser::parse_pattern`] (see that type's
/// own doc comment), so this bound transitively covers every downstream
/// `Pattern` tree-walker too.
const MAX_PATTERN_DEPTH: usize = 256;

/// Maximum number of computed keys (`{(EXPR): P}`, `{"\(EXPR)": P}`) in a
/// single `Pattern` (one `?//` alternative, all nesting levels). Exceeding it
/// returns a clean [`ParseError`]. The matcher pulls each computed key's
/// outputs on demand, running the rest of the walk from inside that key's
/// own generator callback (`walk_pattern_each`, #2872), so every computed key
/// on a match path is one more native frame on the evaluation stack -- a
/// literal key is not, however wide the pattern. A pattern with 100k
/// computed keys overflowed the CLI's 256 MB evaluation stack; this bound
/// keeps that hazard, reachable from query text alone, a parse error
/// instead, with a margin of well over an order of magnitude on that stack
/// (~2.5 KB per computed key in a release build). Recorded in
/// `docs/compliance/jq/limitations.md`.
const MAX_PATTERN_COMPUTED_KEYS: usize = 4096;

/// Maximum recursion depth for a single `Expr` AST. Exceeding it returns a
/// clean [`ParseError`] instead of recursing further.
///
/// Same hazard as [`MAX_PATTERN_DEPTH`], reached through a different
/// construct (#1156): a filter like `-----...5`, `(((...5...)))` or
/// `try try try ... 5` is buildable from query text alone, with no input
/// document, so an unguarded recursion is a process-abort a client controls
/// outright. Measured on `main` before this guard, `parse()` alone aborted
/// with SIGABRT -- before any evaluation -- at 1835 nested parens in a
/// release build and 366 in a debug one; unary minus and `try` were higher
/// (8272/1157 and 6278/1003). 256 sits below the tightest of those with
/// room to spare, and matches [`MAX_PATTERN_DEPTH`] rather than inventing a
/// second number.
///
/// Guarding [`Parser::parse_primary`] alone is sufficient: it is the single
/// point every nesting construct descends through -- parens re-enter via
/// `parse_expr`, and unary minus and `try` recurse into it directly. Chained
/// binary operators, pipes and comma chains are *not* affected, because
/// those parse with a `while` loop rather than recursion, so a thousand-stage
/// pipe never nests more than one level deep here. (A chain of *negated*
/// operands is the one exception since #3397: jq's `'-' Exp` puts the rest of
/// the chain under the negation, so `-1 * -1 * ...` recurses once per
/// factor, through `parse_primary` and so under this counter.)
///
/// Real jq fails gracefully rather than crashing on the same inputs
/// (`jq: error: memory exhausted`, exit 3, at around 10000 nested parens),
/// so matching its exact limit is not the point -- not aborting is.
///
/// **This bounds recursion depth, not stack bytes.** 256 is comfortably
/// safe on the 8 MiB main thread the CLI runs on, in debug and release
/// alike. A caller that drives the parser from a much smaller stack can
/// still overflow below this limit: measured in debug on a 2 MiB thread
/// (cargo's own test-harness size), nested parens and object constructors
/// abort at around 96 levels, `try` at around 256, and unary minus not at
/// all. The guard is still a strict improvement there -- without it *every*
/// depth aborts -- but it is not a stack-size guarantee, which is why the
/// tests below pin the limit on an explicitly sized thread rather than
/// relying on whatever the harness provides. [`MAX_PATTERN_DEPTH`] carries
/// the same caveat; the two deliberately share one number.
///
/// **A binding's body is recursion this counter does not see** (#3397): a
/// chain of `as` bindings nests through `parse_operand` without passing
/// `parse_primary`'s counter, and since #3397 each level re-enters the whole
/// operator ladder (about 13 native frames, where `parse_binding` used
/// about 5). A chain far past this limit still parses -- jq accepts a
/// thousand -- and is bounded by the stack alone, as it always was; it
/// reaches that bound sooner on a small stack. A binding taken inside the
/// unary-minus arm or a `catch` handler runs inside that arm's own
/// `parse_primary`, so `bind_as_if_present` hands the body that unit back
/// (its `credit`) to keep such a chain uncharged too. Bindings nested in
/// brackets or parentheses stay guarded through the bracket's own depth unit.
const MAX_EXPR_DEPTH: usize = 256;

/// The native stack a later walk of the program spends on each definition of a module-level
/// chain (`def f0: ...; def f1: ...; ...`), charged against the stack's room when the parser reads
/// the chain (#7475). The parser reads such a chain in a loop and spends nothing on its length,
/// but the walks after it (the resolver, the def binder, the analyses, a clone of the tree)
/// recurse once per definition, and a long enough chain overflowed the stack in one of them:
/// measured on aarch64, the deepest walk took up to 670 bytes a definition in a release build
/// (400,000 ran, 500,000 aborted, on the CLI's 256 MiB thread) and up to 21 KiB in a debug build
/// (100,000 ran, 150,000 aborted, on 2 GiB). This is about three times the first and twice the
/// second, against the room left to the floor, half the thread's stack, so a chain the parser
/// admits leaves the walks at least that much to spare.
const DEF_CHAIN_LINK_STACK: usize = if cfg!(debug_assertions) {
    48 * 1024
} else {
    2 * 1024
};

/// The native stack the parse and the walks after it (the resolver, the analyses, the evaluator,
/// a clone or a drop of the tree) spend on each level of a jq program's nesting, a bracket, a
/// parenthesis, a `try`, an `if` or a local `def`, charged against the stack's room when the parser
/// starts (#7435). Measured on aarch64 with the charge taken off: the deepest walk of a nesting
/// level took 8.9 to 10.7 KiB in a release build (25,000 levels of parentheses, brackets, `if`s,
/// string interpolations, labels or local `def`s ran on the CLI's 256 MiB thread, 30,000 aborted)
/// and 27 to 54 KiB in a debug one (40,000 ran and 80,000 aborted on 2 GiB). This is about 1.3 and
/// 1.5 times the larger figure, against half the thread's stack (the floor's room), so a program the
/// parser admits leaves the walks more than half the stack to spare: about 9,300 levels in a release
/// build and 13,000 in a debug one, where jq's parser stops at 10,000.
const EXPR_LEVEL_STACK: usize = if cfg!(debug_assertions) {
    80 * 1024
} else {
    14 * 1024
};

/// [`EXPR_LEVEL_STACK`] for one link of a binary-operator chain (`+`, `-`, `*`, `and`, `or`, `//`,
/// a postfix `?`), which the parser reads in a loop and the walks after it recurse down (#7435).
/// Measured the same way: 3.8 to 4.5 KiB a link in a release build (60,000 operands of `+` ran,
/// 70,000 aborted) and 21 to 36 KiB in a debug one (60,000 ran, 100,000 aborted), so this is about
/// 1.3 times the larger figure: about 21,000 links in either build.
const CHAIN_LINK_STACK: usize = if cfg!(debug_assertions) {
    48 * 1024
} else {
    6 * 1024
};

/// jq's own words when its parser runs out of room, `memory exhausted` (a compile error, exit 3):
/// what a program too long for the native-stack floor is refused with (#7475). Out of line, so the
/// recursive parse functions that raise it keep their frames.
#[cold]
#[inline(never)]
fn stack_exhausted_error(position: usize) -> ParseError {
    ParseError::new("memory exhausted", position)
}

/// Whether `error` ends the parse whatever recovery jq's grammar has (#7716): bison's `memory
/// exhausted` ([`stack_exhausted_error`]) aborts the parse and is always reported, and this
/// parser's own limits on a pattern are not syntax errors to recover from.
fn ends_the_parse(error: &ParseError) -> bool {
    error.message == "memory exhausted"
        || error.message.starts_with("pattern nesting exceeds")
        || error.message.starts_with("pattern holds more than")
}

/// yq's `--string-interpolation` (#7025): whether a string literal reads `\(expr)` as an
/// interpolation. Process-wide, as yq's own setting is, so an `eval(..)` text and every other
/// parse in the run read the same one. Only `ParserMode::Yq` consults it.
static YQ_STRING_INTERPOLATION: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(true);

/// Set yq's `--string-interpolation` for every later parse in this process (#7025). With `false`
/// a `\(` in a yq-mode string literal is the two characters, not the start of an interpolation.
pub fn set_yq_string_interpolation(on: bool) {
    YQ_STRING_INTERPOLATION.store(on, core::sync::atomic::Ordering::Relaxed);
}

fn yq_string_interpolation() -> bool {
    YQ_STRING_INTERPOLATION.load(core::sync::atomic::Ordering::Relaxed)
}

/// Nesting levels one step of yq's precedence-40 chain (`==`, `=`, `|=` ...) is charged, since it
/// recurses ([`Parser::parse_yq_forty_group_operand`]).
const YQ_FORTY_GROUP_WEIGHT: usize = 16;

/// yq's refusal of a value followed by a negative number (`1 -16`, `.a -1`; #7998): its tree
/// builder is left two nodes, its words for which are these. `position` is the `-`'s. A number
/// its lexer cannot read is refused for that first (`1 -1e999`, #9069).
#[cold]
#[inline(never)]
fn yq_adjacent_negative_number(input: &str, position: usize) -> ParseError {
    yq_number_token_out_of_range(input, position).unwrap_or_else(|| {
        ParseError::new("bad expression, please check expression syntax", position)
    })
}

/// The operator yq's tree builder is left one argument short of by a `-` that has no left operand
/// (#8048), as [`Parser::yq_minus_owner`] holds it.
#[derive(Clone, Copy, Debug)]
enum YqMinusOwner {
    /// An operator whose spelling is fixed: `,`, `|`, `:`, `;`, `and`, `or`, or a traversal yq's
    /// lexer inserts (`''` after a value, `TRAVERSE_ARRAY` after a bare `.`).
    Named(&'static str),
    /// An operator spelled by the token at this byte offset (`+`, `*+`, `//`, `==`, `|=`, `*=+` ...),
    /// read back by [`yq_operator_token`].
    Token(usize),
}

/// The operator token at `at` in `input`, leading space skipped, as yq's lexer reads it: an
/// arithmetic, comparison or assignment operator with any merge flags (`*+`, `*=+d`). yq has no
/// `//=` token, so `//` followed by `=` is `//` (`'//' expects 2 args`, v4.53.3).
#[cold]
#[inline(never)]
fn yq_operator_token(input: &str, at: usize) -> &str {
    let rest = input.get(at..).unwrap_or("").trim_start();
    let bytes = rest.as_bytes();
    let mut end = match bytes {
        [b'/', b'/', ..] => return &rest[..2],
        [b'|' | b'+' | b'-' | b'/' | b'%' | b'=' | b'!' | b'<' | b'>', b'=', ..] => 2,
        [b'*', b'=', ..] => 2,
        [_, ..] => 1,
        [] => 0,
    };
    if bytes.first() == Some(&b'*') {
        while bytes
            .get(end)
            .is_some_and(|b| matches!(b, b'+' | b'?' | b'n' | b'd' | b'c'))
        {
            end += 1;
        }
    }
    &rest[..end]
}

/// yq's refusal of a `-` with no left operand (#8048): yq has no unary minus, only `Subtract`, so
/// its tree builder pops whatever operand stands before the `-` and the operator that owned that
/// operand is the one left short. `owner` is that operator ([`Parser::yq_minus_owner`]); with none,
/// the `-` itself is short. `position` is the `-`'s.
#[cold]
#[inline(never)]
fn yq_unary_minus(input: &str, owner: Option<YqMinusOwner>, position: usize) -> ParseError {
    let name = match owner {
        None => "-",
        Some(YqMinusOwner::Named(name)) => name,
        Some(YqMinusOwner::Token(at)) => yq_operator_token(input, at),
    };
    ParseError::new(format!("'{name}' expects 2 args but there is 1"), position)
}

/// yq's refusal of a bare `first` with an operand before it (#8444). yq's `first` takes one
/// argument (`firstOpType`, `operation.go`, v4.53.3), and its tree builder lets it take none only
/// when the postfix stack is empty (`createExpressionTree`, `expression_parser.go`). Otherwise
/// `first` pops the operand just before it, as a `-` with no left operand does ([`yq_unary_minus`]),
/// and `owner` is the operator left one argument short: `.a | first` is `'|' expects 2 args but
/// there is 1`. Where nothing stands before it (`first`, `[first]`, `select(first)`,
/// `first | .a`) there is no owner and `first` is yq's own path step (#3551).
#[cold]
#[inline(never)]
fn yq_bare_first_after_operand(input: &str, owner: YqMinusOwner, position: usize) -> ParseError {
    yq_unary_minus(input, Some(owner), position)
}

/// yq's refusal of a metadata assignment with no left operand (`tag = "x"`, `.a | tag = "x"`), the
/// keyword being at `position` (#10279). yq's lexer reads a metadata keyword with its `=` or `|=` as
/// one operator of two arguments, so it pops the operand before it as a `-` does
/// ([`yq_unary_minus`]). With no `owner` the operator itself is short, and yq prints the keyword as
/// it was written; `comments` has a token that includes the `=` or `|=`.
#[cold]
#[inline(never)]
fn yq_dangling_meta_assign(
    input: &str,
    owner: Option<YqMinusOwner>,
    position: usize,
) -> ParseError {
    if owner.is_some() {
        return yq_unary_minus(input, owner, position);
    }
    let rest = &input[position..];
    let word = rest
        .find(|c: char| !is_ident_continue_char(c))
        .unwrap_or(rest.len());
    let name = match (&rest[..word], rest.find('=')) {
        ("comments", Some(equals)) => &rest[..=equals],
        (keyword, _) => keyword,
    };
    ParseError::new(format!("'{name}' expects 2 args but there is 1"), position)
}

/// The refusal of an operator assignment to a `(PATH | key)` target (#6089, #8132).
const KEY_ASSIGN_OPERATORS: &str =
    "(PATH | key) can only be assigned with = or |=, or += a string literal (#6089)";
/// yq v4.53.3's error when `as` is evaluated outside a direct `|` or `ireduce` parent (#8003).
const YQ_AS_NEEDS_PIPE_ERROR: &str = "must use variable with a pipe, e.g. `exp as $x | ...`";

/// Build `Expr::Error(Some(msg // discarded))` so the runtime error raises `msg` without
/// evaluating `discarded` (the non-empty string literal `msg` is truthy), still re-emits over an
/// empty context (`yq_empty_context_reemit_in` sees `Expr::Error(Some(Alternative(Lit, _)))`),
/// and still keeps `discarded` in the AST so the resolver rejects any undefined function call in
/// it (#8003).
#[cold]
#[inline(never)]
fn yq_error_with_discarded(msg: &str, discarded: Expr) -> Expr {
    Expr::Error(Some(Box::new(Expr::Alternative(
        Box::new(Expr::Literal(Literal::String(msg.into()))),
        Box::new(discarded),
    ))))
}

/// One link of yq's right-folding arithmetic level ([`Parser::parse_yq_arithmetic`]):
/// `+ - * / % //` and `*=` (all precedence 42 in `pkg/yqlib/operation.go` at v4.53.3; #5630, #8003).
enum YqArithLink {
    Arith(ArithOp),
    Alternative,
    MulAssign(MergeFlags),
}

/// The yq precedence-40 operator at the top of an expression built by
/// [`Parser::parse_assignment_level`] (#8003). In yq v4.53.3 (`pkg/yqlib/operation.go`), these
/// share precedence 40 with `as` and associate to the right (`expression_postfix.go` pops only a
/// strictly higher precedence), so `A OP B as $x ireduce (...)` parses with `OP` as `ireduce`'s
/// left operand, which `reduceOperator` refuses with
/// `reduce must be given a variables assignment, got <NAME> instead`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum YqFortyOp {
    Assign,
    AddAssign,
    SubtractAssign,
    Equals,
    NotEquals,
    Compare,
    AssignComment,
    AssignTag,
    AssignStyle,
    AssignAnchor,
    AssignAlias,
}

impl YqFortyOp {
    fn from_compare_op(op: CompareOp) -> Self {
        match op {
            CompareOp::Eq => Self::Equals,
            CompareOp::Ne => Self::NotEquals,
            CompareOp::Lt | CompareOp::Le | CompareOp::Gt | CompareOp::Ge => Self::Compare,
        }
    }

    fn yq_name(self) -> &'static str {
        match self {
            Self::Assign => "ASSIGN",
            Self::AddAssign => "ADD_ASSIGN",
            Self::SubtractAssign => "SUBTRACT_ASSIGN",
            Self::Equals => "EQUALS",
            Self::NotEquals => "NOT_EQUALS",
            Self::Compare => "COMPARE",
            Self::AssignComment => "ASSIGN_COMMENT",
            Self::AssignTag => "ASSIGN_TAG",
            Self::AssignStyle => "ASSIGN_STYLE",
            Self::AssignAnchor => "ASSIGN_ANCHOR",
            Self::AssignAlias => "ASSIGN_ALIAS",
        }
    }
}

/// [`Parser::pair_group_budget`]'s starting value (#4185).
const PAIR_GROUP_BUDGET: usize = 256;

/// The variable [`join_expr`] binds `$idx` to. It contains a space, so no
/// program can spell it and neither `stream`, `idx_expr` nor `join_expr` can
/// capture or shadow it.
pub(crate) const JOIN_IDX_VAR: &str = "JOIN idx";

/// jq 1.7.1's `builtin.jq` definitions of `JOIN`, as an [`Expr`] (#3046):
///
/// ```text
/// def JOIN($idx; idx_expr): [.[] | [., $idx[idx_expr]]];
/// def JOIN($idx; stream; idx_expr): stream | [., $idx[idx_expr]];
/// def JOIN($idx; stream; idx_expr; join_expr): stream | [., $idx[idx_expr]] | join_expr;
/// ```
///
/// A `$param` binds each output of its argument in turn, which is the `as`
/// binding below. `args` holds two to four arguments, `idx` first.
fn join_expr(mut args: Vec<Expr>) -> Expr {
    debug_assert!((2..=4).contains(&args.len()), "JOIN takes 2 to 4 arguments");
    let idx = args.remove(0);
    let pair = |idx_expr: Expr| {
        Expr::Array(Box::new(Expr::Comma(vec![
            Expr::Identity,
            Expr::IndexExpr {
                target: Box::new(Expr::Var(JOIN_IDX_VAR.to_string())),
                key: Box::new(idx_expr),
            },
        ])))
    };
    let mut args = args.into_iter();
    let body = match (args.next(), args.next(), args.next()) {
        (Some(idx_expr), None, None) => Expr::Array(Box::new(Expr::Pipe(
            vec![Expr::Iterate, pair(idx_expr)].into(),
        ))),
        (Some(stream), Some(idx_expr), None) => Expr::Pipe(vec![stream, pair(idx_expr)].into()),
        (Some(stream), Some(idx_expr), Some(join)) => {
            Expr::Pipe(vec![stream, pair(idx_expr), join].into())
        }
        _ => unreachable!("parse_join_expr passes two to four arguments"), // patchcov: coverage tolerate-line reason="unreachable: parse_join_expr only calls join_expr with two to four arguments (#3046)"
    };
    Expr::As {
        expr: Box::new(idx),
        var: JOIN_IDX_VAR.to_string(),
        body: Box::new(body),
    }
}

/// The arguments [`join_expr`] was built from, in call order, or `None` if
/// `expr` is not one of its desugarings -- what lets a user `def JOIN(..)`
/// still shadow it (#2036's `builtin_fallback`, read back by `resolve.rs`).
/// The inverse of `join_expr`, kept beside it so the two cannot drift.
pub(crate) fn join_expr_into_args(expr: Expr) -> Result<Vec<Expr>, Expr> {
    let (idx, body) = match expr {
        Expr::As { expr, var, body } if var == JOIN_IDX_VAR => (expr, body),
        other => return Err(other),
    };
    let idx_expr_of = |pair: Expr| match pair {
        Expr::Array(inner) => match *inner {
            Expr::Comma(mut items) => match items.pop() {
                Some(Expr::IndexExpr { key, .. }) => *key,
                _ => unreachable!("join_expr's pair is `[., $idx[idx_expr]]`"), // patchcov: coverage tolerate-line reason="unreachable: join_expr builds only this shape, and only join_expr names JOIN_IDX_VAR, which no program can spell (#3046)"
            },
            _ => unreachable!("join_expr's pair is `[., $idx[idx_expr]]`"), // patchcov: coverage tolerate-line reason="unreachable: join_expr builds only this shape, and only join_expr names JOIN_IDX_VAR, which no program can spell (#3046)"
        },
        _ => unreachable!("join_expr's pair is `[., $idx[idx_expr]]`"), // patchcov: coverage tolerate-line reason="unreachable: join_expr builds only this shape, and only join_expr names JOIN_IDX_VAR, which no program can spell (#3046)"
    };
    let mut args = alloc::vec![*idx];
    let stages = match *body {
        // JOIN/2: `[.[] | pair]` -- the `.[]` is not an argument.
        Expr::Array(inner) => match *inner {
            Expr::Pipe(stages) => stages.into_iter().skip(1).collect(),
            _ => unreachable!("join_expr's JOIN/2 body is `[.[] | pair]`"), // patchcov: coverage tolerate-line reason="unreachable: join_expr builds only this shape, and only join_expr names JOIN_IDX_VAR, which no program can spell (#3046)"
        },
        // JOIN/3: `stream | pair`; JOIN/4: `stream | pair | join_expr`
        Expr::Pipe(stages) => stages,
        _ => unreachable!("join_expr builds an array or a pipe"), // patchcov: coverage tolerate-line reason="unreachable: join_expr builds only this shape, and only join_expr names JOIN_IDX_VAR, which no program can spell (#3046)"
    };
    // The pair stage carries `idx_expr`; every other stage is its own argument.
    for stage in stages {
        let is_pair = is_join_pair(&stage);
        args.push(if is_pair { idx_expr_of(stage) } else { stage });
    }
    Ok(args)
}

/// Whether `stage` is the `[., $idx[idx_expr]]` pair stage [`join_expr`]
/// builds -- the one stage that carries an argument inside it rather than
/// being one.
fn is_join_pair(stage: &Expr) -> bool {
    matches!(stage, Expr::Array(inner) if matches!(inner.as_ref(), Expr::Comma(items) if matches!(items.last(), Some(Expr::IndexExpr { target, .. }) if matches!(target.as_ref(), Expr::Var(v) if v == JOIN_IDX_VAR))))
}

/// The arguments a [`join_expr`] desugaring was built from, borrowed in call
/// order, for a caller that visits them rather than takes them (#3391).
/// `idx` and `body` are the parts of its `Expr::As`, which the caller has
/// already matched on [`JOIN_IDX_VAR`]; the synthetic `.[]` and pair scaffolding
/// is not an argument and is not returned.
pub(crate) fn join_expr_operands_mut<'a>(
    idx: &'a mut Expr,
    body: &'a mut Expr,
) -> Vec<&'a mut Expr> {
    let stages: Vec<&mut Expr> = match body {
        // JOIN/2: `[.[] | pair]` -- the `.[]` is not an argument.
        Expr::Array(inner) => match inner.as_mut() {
            Expr::Pipe(stages) => stages.iter_mut().skip(1).collect(),
            _ => unreachable!("join_expr's JOIN/2 body is `[.[] | pair]`"), // patchcov: coverage tolerate-line reason="unreachable: join_expr builds only this shape, and only join_expr names JOIN_IDX_VAR, which no program can spell (#3046)"
        },
        // JOIN/3: `stream | pair`; JOIN/4: `stream | pair | join_expr`
        Expr::Pipe(stages) => stages.iter_mut().collect(),
        _ => unreachable!("join_expr builds an array or a pipe"), // patchcov: coverage tolerate-line reason="unreachable: join_expr builds only this shape, and only join_expr names JOIN_IDX_VAR, which no program can spell (#3046)"
    };
    let mut operands = alloc::vec![idx];
    for stage in stages {
        operands.push(if is_join_pair(stage) {
            match stage {
                Expr::Array(inner) => match inner.as_mut() {
                    Expr::Comma(items) => match items.last_mut() {
                        Some(Expr::IndexExpr { key, .. }) => key.as_mut(),
                        _ => unreachable!("join_expr's pair is `[., $idx[idx_expr]]`"), // patchcov: coverage tolerate-line reason="unreachable: is_join_pair just matched this shape, and only join_expr names JOIN_IDX_VAR, which no program can spell (#3046)"
                    },
                    _ => unreachable!("join_expr's pair is `[., $idx[idx_expr]]`"), // patchcov: coverage tolerate-line reason="unreachable: is_join_pair just matched this shape, and only join_expr names JOIN_IDX_VAR, which no program can spell (#3046)"
                },
                _ => unreachable!("join_expr's pair is `[., $idx[idx_expr]]`"), // patchcov: coverage tolerate-line reason="unreachable: is_join_pair just matched this shape, and only join_expr names JOIN_IDX_VAR, which no program can spell (#3046)"
            }
        } else {
            stage
        });
    }
    operands
}

/// [`join_expr_into_args`]'s arity, without moving anything.
pub(crate) fn join_expr_arity(expr: &Expr) -> Option<usize> {
    match expr {
        Expr::As { var, body, .. } if var == JOIN_IDX_VAR => Some(match body.as_ref() {
            Expr::Array(_) => 2,
            Expr::Pipe(stages) => stages.len() + 1,
            _ => unreachable!("join_expr builds an array or a pipe"), // patchcov: coverage tolerate-line reason="unreachable: join_expr builds only this shape, and only join_expr names JOIN_IDX_VAR, which no program can spell (#3046)"
        }),
        _ => None,
    }
}

/// One backslash escape of a yq string literal, `c` being the character after the backslash (#4916).
///
/// Real yq's lexer decodes `\n \t \r \b \f \a \v \" \\` and keeps every other backslash sequence
/// as written, the backslash included: `"\d"` is the two characters `\d`, which is what lets
/// `test("\d+")` reach the regex engine, and `"\u0041"` is six characters, not `A` (live against
/// the pinned v4.53.3). jq decodes `\u` and `\/` and rejects the rest.
fn push_yq_string_escape(out: &mut String, c: char) {
    match yq_string_escape(c) {
        Some(decoded) => out.push(decoded),
        None => {
            out.push('\\');
            out.push(c);
        }
    }
}

/// The character yq's lexer decodes `\c` to, for the escapes it reads (#4916); `None` for every other
/// character, whose backslash stays as text. The one list [`push_yq_string_escape`] and
/// [`push_yq_backslash_run`] share.
fn yq_string_escape(c: char) -> Option<char> {
    Some(match c {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'b' => '\x08',
        'f' => '\x0C',
        'a' => '\x07',
        'v' => '\x0B',
        '"' => '"',
        '\\' => '\\',
        _ => return None,
    })
}

/// A run of `n` (at least one) backslashes in a yq string literal, before `next` (the character after
/// the run, `None` at the end of the program), as yq reads it when interpolation is on and every
/// interpolation of the string closes (#7102): it collapses backslash pairs twice, once in its lexer
/// and once more when the string is read. The lexer turns each pair into one backslash and, for an odd
/// `n`, reads the last backslash with `next` as an escape (decoded when [`yq_string_escape`] knows it,
/// kept as `\next` when it does not); the second pass turns each pair of the backslashes left into one
/// and keeps a lone one, and decodes nothing. Captured against yq v4.53.3 for `n` = 1..14 before
/// `x n t r b f a v d u0041 / 0 e é` and a space, before the closing quote, and in a string with a slot
/// before and after it. Returns the escape `next` forms with the odd backslash (which the caller must
/// then skip), if it does.
///
/// A run before `(` is [`yq_backslash_run_starts_interpolation`]'s (#7063).
fn push_yq_backslash_run(out: &mut String, n: usize, next: Option<char>) -> Option<char> {
    let pairs = n / 2;
    let decoded = if n % 2 == 1 {
        next.and_then(yq_string_escape)
    } else {
        None
    };
    // An odd backslash that reads no escape stays in front of `next` and so is collapsed too.
    let left = if n % 2 == 1 && decoded.is_none() {
        pairs + 1
    } else {
        pairs
    };
    out.extend(core::iter::repeat_n('\\', left.div_ceil(2)));
    if let Some(c) = decoded {
        out.push(c);
    }
    next.filter(|_| decoded.is_some())
}

/// How many backslashes yq's lexer keeps for a run of `n` before a character that is not `(`, or
/// before a `(` it does not read as an interpolation (#7063): `ceil(n / 4)`, as if the run were
/// collapsed pair by pair twice (`\\` to `\`, once by the lexer and once again when the string is
/// read), captured against yq v4.53.3 for n = 0..14.
fn yq_backslashes_kept(n: usize) -> usize {
    n.div_ceil(4)
}

/// How many backslashes yq keeps for a run of `n` (at least one) before a `(` in a string with an unclosed
/// interpolation, which makes it skip them all (#7063): `n / 2 + 1`, a run that would have started an
/// interpolation and one that would not alike (n = 1..13 keep 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, live against
/// yq v4.53.3, in a string with another run before it and in one with another after it).
fn yq_backslashes_kept_in_a_string_that_skips_interpolation(n: usize) -> usize {
    n / 2 + 1
}

/// Whether yq's lexer reads a run of `n` (at least one) backslashes before `(` as the start of an
/// interpolation, `\(`: when `n / 2` is even (#7063). A single backslash does, a pair does not,
/// three do not, four do, and so on (n = 1, 4, 5, 8, 9 interpolate; 0, 2, 3, 6, 7 do not, live against
/// yq v4.53.3, with the same answer after a prefix, before a suffix and for a second slot).
fn yq_backslash_run_starts_interpolation(n: usize) -> bool {
    n >= 1 && (n / 2).is_multiple_of(2)
}

/// Find the byte offset (relative to `rest`, which starts immediately after `\(`) of the closing
/// `)` of a yq interpolation slot, counting nested parentheses and applying #7105's backslash
/// rules up to the first unescaped `"` or EOF.
///
/// Returns `Ok(close_offset)` when `depth` returns to 0 at `rest.as_bytes()[close_offset] == b')'`,
/// or `Err(stop_offset)` when an unescaped `"` (at `stop_offset`) or EOF (`stop_offset == rest.len()`)
/// is reached while `depth > 0`.
fn yq_scan_interpolation_slot_end(rest: &str) -> Result<usize, usize> {
    let bytes = rest.as_bytes();
    let mut depth = 1usize;
    let mut j = 0usize;
    while j < bytes.len() && bytes[j] != b'"' {
        match bytes[j] {
            // A run of backslashes is read with the character after it (#7105). A `"`
            // after an odd run does not end the slot. A `(` counts as an open
            // whatever precedes it, so the `\(` of a nested `\(z\(1)` is one. A `)`
            // counts as a close unless the run, collapsed once (`ceil(n / 2)`), is odd:
            // `\)` and `\\)` do not close a slot, `\\\)` does.
            b'\\' => {
                let run_start = j;
                while j < bytes.len() && bytes[j] == b'\\' {
                    j += 1;
                }
                let run = j - run_start;
                match bytes.get(j) {
                    Some(b'"') if run % 2 == 1 => {}
                    Some(b'"') | None => continue,
                    Some(b'(') => depth += 1,
                    Some(b')') if run.div_ceil(2).is_multiple_of(2) => {
                        depth -= 1;
                        if depth == 0 {
                            return Ok(j);
                        }
                    }
                    Some(_) => {}
                }
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(j);
                }
            }
            _ => {}
        }
        j += 1;
    }
    Err(j)
}

/// Find the byte offset (relative to `rest`, which starts immediately after `\(`) of the closing
/// `)` of a yq `--jq-extensions` interpolation slot (#8472). Respects nested `"..."` string
/// literals and nested `\(...)` interpolations inside them so jq-syntax slots such as
/// `"\("a)b")"` and `"\("a \(.b | first)")"` find the matching outer `)`.
fn yq_scan_jq_ext_slot_end(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    // `false` = inside `(...)` / `\(... )`, `true` = inside a nested `"..."` string literal.
    let mut stack = alloc::vec![false];
    let mut j = 0usize;
    while j < bytes.len() {
        let in_string = stack[stack.len() - 1];
        if in_string {
            match bytes[j] {
                b'\\' => {
                    let run_start = j;
                    while j < bytes.len() && bytes[j] == b'\\' {
                        j += 1;
                    }
                    let run = j - run_start;
                    match bytes.get(j) {
                        Some(b'"') if run % 2 == 1 => j += 1,
                        Some(b'(') if yq_backslash_run_starts_interpolation(run) => {
                            stack.push(false);
                            j += 1;
                        }
                        _ => {}
                    }
                }
                b'"' => {
                    stack.pop();
                    j += 1;
                }
                _ => j += 1,
            }
        } else {
            match bytes[j] {
                b'#' => {
                    while j < bytes.len() && bytes[j] != b'\n' {
                        j += 1;
                    }
                }
                b'\\' => {
                    let run_start = j;
                    while j < bytes.len() && bytes[j] == b'\\' {
                        j += 1;
                    }
                    let run = j - run_start;
                    match bytes.get(j) {
                        Some(b'"') if run % 2 == 1 => j += 1,
                        Some(b'(') => {
                            stack.push(false);
                            j += 1;
                        }
                        Some(b')') if run.div_ceil(2).is_multiple_of(2) => {
                            stack.pop();
                            if stack.is_empty() {
                                return Some(j);
                            }
                            j += 1;
                        }
                        Some(b')') => j += 1,
                        _ => {}
                    }
                }
                b'"' => {
                    stack.push(true);
                    j += 1;
                }
                b'(' => {
                    stack.push(false);
                    j += 1;
                }
                b')' => {
                    stack.pop();
                    if stack.is_empty() {
                        return Some(j);
                    }
                    j += 1;
                }
                _ => j += 1,
            }
        }
    }
    None
}

/// Whether every interpolation of the yq string literal whose text starts at `rest` (just past its
/// opening quote) is closed (#7063).
///
/// yq reads a string up to the first `"` that is not escaped, then looks in that text for `\(`: if
/// any one has no matching `)` (counting nested parentheses, up to the end of the text), yq warns
/// `unclosed interpolation string, skipping interpolation` and uses the string **as written**, so
/// the closed interpolations before it stay text too (`"\(1)\("` is `\(1)\(`, not `1\(`). A string
/// that never ends is the parser's own error, not an unclosed interpolation.
fn yq_string_interpolations_are_closed(rest: &str) -> bool {
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return true,
            b'\\' => {
                let run_start = i;
                while i < bytes.len() && bytes[i] == b'\\' {
                    i += 1;
                }
                let run = i - run_start;
                match bytes.get(i) {
                    Some(b'(') if yq_backslash_run_starts_interpolation(run) => {
                        match yq_scan_interpolation_slot_end(&rest[i + 1..]) {
                            Ok(rel_close) => i = i + 1 + rel_close + 1,
                            Err(rel_stop) => {
                                let j = i + 1 + rel_stop;
                                // The slot ended at a `"`. When a term follows it directly (`"\("x")"`) that
                                // is a string literal inside a slot, jq syntax that yq's lexer rejects, so the
                                // string is not read as text here: the slot is parsed and refused (#5452).
                                let after = rest.get(j + 1..).unwrap_or("").trim_start();
                                let juxtaposed = bytes.get(j) == Some(&b'"')
                                    && after.chars().next().is_some_and(|c| {
                                        c.is_alphanumeric() || matches!(c, '_' | '$' | '"')
                                    });
                                return juxtaposed || bytes.get(j).is_none();
                            }
                        }
                    }
                    // An odd run escapes the quote after it.
                    Some(b'"') if run % 2 == 1 => i += 1,
                    _ => {}
                }
            }
            _ => i += 1,
        }
    }
    true
}

/// Length in bytes of the exponent that starts `rest`, `[eE][+-]?[0-9]+`, or 0 when `rest` does
/// not start one. jq's lexer matches the longest number token, so an `e` that no digit follows
/// ends the number before it and starts the next token (`2else`, `3end`, #7496).
fn number_exponent_len(rest: &[u8]) -> usize {
    if !matches!(rest.first(), Some(b'e' | b'E')) {
        return 0;
    }
    let sign = usize::from(matches!(rest.get(1), Some(b'+' | b'-')));
    let digits = rest[1 + sign..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits == 0 {
        0
    } else {
        1 + sign + digits
    }
}

/// Whether yq's lexer reads an exponent after `mantissa` (#9084): its float token is
/// `-?[1-9](\.[0-9]+)?[Ee][-+]?[0-9]+`, so only one non-zero digit, with or without a fraction,
/// takes one. `12e5`, `0e5`, `0.5e5` and `012e5` are a number and then the text `e5`, which no
/// token takes: `lexer: invalid input text "e5"`.
fn yq_mantissa_takes_exponent(mantissa: &str) -> bool {
    let unsigned = mantissa.strip_prefix('-').unwrap_or(mantissa).as_bytes();
    match unsigned {
        [b'1'..=b'9'] => true,
        [b'1'..=b'9', b'.', fraction @ ..] => {
            !fraction.is_empty() && fraction.iter().all(u8::is_ascii_digit)
        }
        _ => false,
    }
}

/// yq's `lexer: invalid input text "..."` for the program from `at`: the text a lexer rule could
/// not take, cut to 16 characters and `...` when longer, and quoted as Go's `%q` quotes it
/// (participle's message, yq v4.53.3: `12e5abcdefghijklmno` is `"e5abcdefghijklmn..."`, and a form
/// feed, a NBSP and U+3000 after it are `\f`, `\u00a0` and `\u3000`).
fn yq_invalid_input_text(input: &str, at: usize) -> ParseError {
    let rest = &input[at..];
    let quoted = match rest.char_indices().nth(16) {
        Some((cut, _)) => super::eval::go_quote_bytes(format!("{}...", &rest[..cut]).as_bytes()),
        None => super::eval::go_quote_bytes(rest.as_bytes()),
    };
    ParseError::new(format!("lexer: invalid input text {quoted}"), at)
}

/// yq's refusal of a decimal number literal it cannot read (#9069), or `None` when it reads it.
///
/// yq's lexer reads an integer token (`-?[0-9]+`) with `strconv.ParseInt(text, 10, 64)` and any
/// other number token with `strconv.ParseFloat(text, 64)`, and an error from either refuses the
/// program: an integer past `i64` and a float past `f64` (`1e999`, `1.8e308`) are refused, while a
/// float that underflows (`1e-999`) is read. `text` is the token, with its `-` when one was written
/// right before the digits. jq reads every one of these, so jq mode never calls this.
fn yq_number_literal_out_of_range(text: &str) -> Option<String> {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let reader = if !unsigned.is_empty() && unsigned.bytes().all(|b| b.is_ascii_digit()) {
        if parse_i64_exact(text).is_some() {
            return None;
        }
        "ParseInt"
    } else if text.parse::<f64>().is_ok_and(f64::is_infinite) {
        "ParseFloat"
    } else {
        return None;
    };
    Some(format!(
        "strconv.{reader}: parsing \"{text}\": value out of range"
    ))
}

/// Where the mantissa of the number token at `at` ends, `-?[0-9]+(\.[0-9]+)?`; `None` with no
/// digit there.
fn yq_mantissa_end(bytes: &[u8], at: usize) -> Option<usize> {
    let mut end = at + usize::from(bytes.get(at) == Some(&b'-'));
    let digits_start = end;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    if end == digits_start {
        return None;
    }
    if bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
        end += 1;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
    }
    Some(end)
}

/// [`yq_number_literal_out_of_range`] of the number token at `at`, as a parse error there.
///
/// This is read where the parser would otherwise refuse at the literal itself: `1 -1e999` and
/// `to_json(1e999)` are refused for the literal, where `1 -1` and `to_json(1.5)` are a bad
/// expression. [`yq_first_lexer_error`] finds a literal anywhere else.
/// The token is yq's (`-?[0-9]+(\.[0-9]+)?`, with an exponent only after one non-zero digit), and
/// an exponent after any other mantissa is yq's lexer error at its `e` (`1 -12e5`, #9084); with no
/// digit at `at` it is `None`.
fn yq_number_token_out_of_range(input: &str, at: usize) -> Option<ParseError> {
    let bytes = input.as_bytes();
    let mut end = yq_mantissa_end(bytes, at)?;
    let exponent_len = number_exponent_len(&bytes[end..]);
    if exponent_len > 0 && !yq_mantissa_takes_exponent(&input[at..end]) {
        // yq converts the number token it has taken before it lexes on, so a mantissa out of range
        // is refused for that first (`1 -99999999999999999999e5`).
        let error = yq_number_literal_out_of_range(&input[at..end]).map_or_else(
            || yq_invalid_input_text(input, end),
            |m| ParseError::new(m, at),
        );
        return Some(error);
    }
    end += exponent_len;
    yq_number_literal_out_of_range(&input[at..end]).map(|message| ParseError::new(message, at))
}

/// yq's refusal of a hexadecimal integer past `i64`, whose `digits` start at `at + 2`.
fn yq_hex_out_of_range(digits: &str, at: usize) -> ParseError {
    ParseError::new(
        format!("strconv.ParseInt: parsing \"{digits}\": value out of range"),
        at,
    )
}

/// The word alternatives of yq's lexer rules, in rule order, the first match winning
/// (`lexer_participle.go`, v4.53.3; `_?` is an optional `_`). `as` shadows `ascii_upcase`, as it
/// does in yq.
const YQ_WORD_RULES: &str = "line_?comment lineComment head_?comment headComment \
    foot_?comment footComment as ref length line column eval to_?number map_?values map filter \
    pick omit flatten format_datetime now tz from_?unix to_?unix with_dtf error shuffle sortKeys \
    sort_?keys array_?to_?map root from_?yaml from_?json to_?yaml to_?json from_?props \
    to_?props from_?xml to_?xml from_?csv to_?csv from_?tsv to_?tsv load_?xml xml_?load \
    load_?base64 load_?props load_?str str_?load load system splitDoc split_?doc select has \
    unique_?by unique group_?by explode or and not ireduce join sub match capture test sort_?by \
    sort first reverse any_c any all_c all contains split parents parent keys key is_?key \
    file_?name fileName file_?index fileIndex fi path set_?path del_?paths to_?entries toEntries \
    from_?entries fromEntries with_?entries withEntries with collect del style tag type kind \
    anchor alias documentIndex document_?index di upcase ascii_?upcase downcase \
    ascii_?downcase trim to_?string envsubst min max pivot @yamld @jsond @yaml @json @propsd \
    @props @xmld @xml @csvd @csv @tsvd @tsv @base64d @base64 @urid @uri @sh";

/// How many bytes of `rest` yq's lexer takes as one word token; `None` when no rule starts there.
/// `env(..)` and `strenv(..)` are one token through the `)`, and `true`, `false` and `null` match
/// in any case. So are `envsubst(..)` with options, and `comments` only with the `=` or `|=`
/// after it: yq has no bare `comments`. The `@` formats are in [`YQ_WORD_RULES`] with the words.
#[cold]
#[inline(never)]
fn yq_word_token_len(rest: &str) -> Option<usize> {
    let rule_len = |pattern: &str| {
        let mut len = 0;
        for (i, part) in pattern.split("_?").enumerate() {
            len += usize::from(i > 0 && rest[len..].starts_with('_'));
            if !rest[len..].starts_with(part) {
                return None;
            }
            len += part.len();
        }
        Some(len)
    };
    let constant = ["true", "false", "null"].into_iter().find(|word| {
        rest.get(..word.len())
            .is_some_and(|text| text.eq_ignore_ascii_case(word))
    });
    if let Some(word) = constant {
        return Some(word.len());
    }
    if rest.starts_with("env(") || rest.starts_with("strenv(") {
        // The name between the parentheses is not empty, and may be a `(`.
        let name_at = rest.find('(')? + 1;
        return rest
            .find(')')
            .filter(|&close| close > name_at)
            .map(|close| close + 1);
    }
    if let Some(tail) = rest.strip_prefix("comments") {
        // `\s` in yq's regular expression; `|=` or `=` is part of the token.
        let after = tail.trim_start_matches([' ', '\t', '\n', '\x0c', '\r']);
        let op = after.strip_prefix('|').unwrap_or(after).strip_prefix('=');
        return op.map(|left| rest.len() - left.len());
    }
    if let Some(mut options) = rest.strip_prefix("envsubst(") {
        let all = options.len();
        while let Some(left) = ["ne", "nu", "ff", " ", ","]
            .iter()
            .find_map(|option| options.strip_prefix(option))
        {
            options = left;
        }
        // Without a `)` after at least one option, `envsubst` is the word and `(` follows it.
        if options.len() < all && options.starts_with(')') {
            return Some(rest.len() - options.len() + 1);
        }
    }
    YQ_WORD_RULES.split_ascii_whitespace().find_map(rule_len)
}

/// Whether `byte`, where no name, number, string, comment or longer operator starts, is text
/// yq's lexer takes. A carriage return and a form feed are taken only beside some operators, so
/// they are not judged.
fn yq_lexes_punctuation(byte: u8) -> bool {
    b"()[]{}.,;:|/%+-<>~ \t\n\r\x0c".contains(&byte)
}

/// The first number literal yq's lexer cannot read (#9083), or the first other text none of its
/// rules takes (#9098: `abc`, `1_000`, `@zzz`, the `y` of `lengthy`, a stray `?`).
///
/// yq lexes the whole program before it builds a tree, so this is reported ahead of a parse error
/// anywhere in it. `input` is walked by yq's token rules as far as they decide where a name or a
/// number can start and end: not in a comment, a string, a path element or a variable.
/// `--jq-extensions` judges only numbers, as it reads jq's names and punctuation. It is read
/// for a program that has already failed to parse, so it chooses among errors and never refuses
/// a program.
#[cold]
#[inline(never)]
fn yq_first_lexer_error(input: &str, jq_extensions: bool) -> Option<ParseError> {
    let bytes = input.as_bytes();
    let run = |from: usize, keep: fn(u8) -> bool| {
        from + bytes[from..].iter().take_while(|&&b| keep(b)).count()
    };
    let is_name = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'#' => at = run(at, |b| b != b'\n'),
            // A `\` takes any character but a newline, so one before a newline leaves yq no
            // string token.
            b'"' => {
                let quote = at;
                let mut escaped_newline = false;
                at += 1;
                while at < bytes.len() && bytes[at] != b'"' {
                    let escape = bytes[at] == b'\\';
                    escaped_newline |= escape && bytes.get(at + 1) == Some(&b'\n');
                    at += 1 + usize::from(escape);
                }
                if (at >= bytes.len() || escaped_newline) && !jq_extensions {
                    return Some(yq_invalid_input_text(input, quote));
                }
                at += 1;
            }
            // `..` and `...` are tokens of their own, with no key after them.
            b'.' if bytes.get(at + 1) == Some(&b'.') => {
                at += 2 + usize::from(bytes.get(at + 2) == Some(&b'.'));
            }
            // `.a1e999`, `.5`: a key. `."a"?` is one token too, but only with no space in the
            // name: `."a b"` is the key `"a` and then `b"`. jq's `."a b"` is left to the string
            // arm.
            b'.' if !jq_extensions || bytes.get(at + 1) != Some(&b'"') => {
                at += 1;
                let quoted = bytes[at..].strip_prefix(b"\"").and_then(|name| {
                    let len = name.iter().position(|&b| b == b' ' || b == b'"')?;
                    (len > 0 && name[len] == b'"').then_some(len + 2)
                });
                if let Some(len) = quoted {
                    at += len;
                    at += usize::from(bytes.get(at) == Some(&b'?'));
                } else {
                    at += input[at..]
                        .chars()
                        .take_while(|&c| is_yq_path_element_char(c))
                        .map(char::len_utf8)
                        .sum::<usize>();
                }
            }
            // The `c`s and flags of `=c` and `*=nd` are part of the operator, and `?` of `]?`.
            b']' => at += 1 + usize::from(bytes.get(at + 1) == Some(&b'?')),
            // A `$` with no name after it is left to the last arm.
            b'$' if bytes.get(at + 1).is_some_and(|&b| is_name(b)) => at = run(at + 1, is_name),
            b'=' | b'!' | b'<' | b'>' | b'+' | b'-' if bytes.get(at + 1) == Some(&b'=') => at += 2,
            b'=' => at = run(at + 1, |b| b == b'c'),
            // `|=` is one operator, so `|==c` is `|=` and then `=c`.
            b'|' if bytes.get(at + 1) == Some(&b'=') => at = run(at + 2, |b| b == b'c'),
            b'*' => {
                at += 1 + usize::from(bytes.get(at + 1) == Some(&b'='));
                at = run(at, |b| b"+|?cdn".contains(&b));
            }
            b'0' if matches!(bytes.get(at + 1), Some(b'x' | b'X'))
                && bytes.get(at + 2).is_some_and(u8::is_ascii_hexdigit) =>
            {
                let end = run(at + 2, |b| b.is_ascii_hexdigit());
                let digits = &input[at + 2..end];
                if i64::from_str_radix(digits, 16).is_err() {
                    return Some(yq_hex_out_of_range(digits, at));
                }
                at = end;
            }
            // yq takes one token at a time (`lengthy` is `length` and `y`), so the end of a name
            // is not read: that would be quadratic over `andandand..`.
            b if !jq_extensions && (b.is_ascii_alphabetic() || b == b'_' || b == b'@') => {
                let Some(len) = yq_word_token_len(&input[at..]) else {
                    return Some(yq_invalid_input_text(input, at));
                };
                at += len;
            }
            b if b.is_ascii_alphabetic() || b == b'_' || b == b'@' => {
                let end = run(at + 1, is_name);
                // `env(..)` and `strenv(..)` are one token: the name runs to the `)`.
                let names_a_variable =
                    input[at..end].ends_with("env") && bytes.get(end) == Some(&b'(');
                at = if names_a_variable {
                    run(end, |b| b != b')')
                } else {
                    end
                };
            }
            _ => match yq_mantissa_end(bytes, at) {
                Some(mantissa_end) => {
                    let end = mantissa_end + number_exponent_len(&bytes[mantissa_end..]);
                    // `--jq-extensions` reads an exponent after any mantissa (#9084).
                    let error = if jq_extensions {
                        yq_number_literal_out_of_range(&input[at..end])
                            .map(|message| ParseError::new(message, at))
                    } else {
                        yq_number_token_out_of_range(input, at)
                    };
                    if error.is_some() {
                        return error;
                    }
                    at = end;
                }
                None if jq_extensions || yq_lexes_punctuation(bytes[at]) => at += 1,
                None => return Some(yq_invalid_input_text(input, at)),
            },
        }
    }
    None
}

/// The error yq reports for a program that stopped at `stopped`: its lexer's, if that has one no
/// later in the program ([`yq_first_lexer_error`]).
#[cold]
#[inline(never)]
fn yq_lexer_error_first(input: &str, stopped: ParseError, jq_extensions: bool) -> ParseError {
    // The refusal of a jq-only name is where yq's lexer stops too.
    let lexed = stopped.message.starts_with("lexer: ")
        || stopped.message.starts_with("strconv.")
        || stopped.message.contains("is not part of yq's syntax")
        || stopped.message.ends_with("is not supported in yq mode");
    match yq_first_lexer_error(input, jq_extensions) {
        Some(found) if !lexed || found.position < stopped.position => found,
        _ => stopped,
    }
}

/// `text` with the redundant leading zeros of its integer part dropped (`007.50` is `7.50`,
/// `-00e1` is `-0e1`, `00` is `0`), or `None` when it has none (#5615).
fn strip_redundant_leading_zeros(text: &str) -> Option<String> {
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let zeros = digits.bytes().take_while(|&b| b == b'0').count();
    let int_len = digits.bytes().take_while(u8::is_ascii_digit).count();
    // Keep one digit: all-zero integer part (`00`) leaves its last zero.
    let drop = zeros.min(int_len.saturating_sub(1));
    (drop > 0).then(|| format!("{sign}{}", &digits[drop..]))
}

/// Whether `c` can be part of an unquoted path element in yq's lexer (#4237).
///
/// yq's `PathElement` token is `\.[^ ;\}\{\:\[\],\|\.\[\(\)=\n!]+\??`
/// (`lexer_participle.go`, v4.53.3): after a `.`, every character but the ones
/// listed belongs to the name, operators included. So `.a+1` is the key `a+1`, `.>1` the
/// key `>1`, and `.a<=3` is the key `a<` assigned `3`. Only a space (or one of the listed
/// punctuation marks) ends the name, which is why `. > 1`, `.a > 1` and `.a >1` compare.
fn is_yq_path_element_char(c: char) -> bool {
    !matches!(
        c,
        ' ' | ';' | '}' | '{' | ':' | '[' | ']' | ',' | '|' | '.' | '(' | ')' | '=' | '\n' | '!'
    )
}

/// A yq name that does not start like an identifier (`.1`, `.>1`, `.$x`, `.@x`): a path-element
/// character that is neither a letter nor `_`, and not the `"` that opens a quoted name.
fn begins_yq_name_outside_an_identifier(c: char) -> bool {
    is_yq_path_element_char(c) && c != '"' && !is_ident_start_char(c)
}

/// The one definition of "does a bare identifier (function/parameter name,
/// zero-arg call, `def` name) start here" -- underscore included, since jq
/// accepts `_` as an identifier-start character throughout and
/// leading-underscore names (`def _walk: ...`) are a common real-jq library
/// convention. Shared by [`collect_def_names`]'s own local scan,
/// [`Parser::parse_ident`], and `Parser::parse_primary_inner`'s bare-name
/// dispatch gate (#2728: those three had drifted -- `parse_ident` and
/// `collect_def_names` already included `_`, the dispatch gate didn't, so a
/// leading `_` reached `parse_ident` only when something else had already
/// decided to call it -- exactly the "duplicated predicates diverge
/// silently" failure mode CLAUDE.md's #106 note warns about, now closed by
/// having one definition instead of three hand-kept copies).
///
/// ASCII only (#7433): jq's identifier is `[a-zA-Z_][a-zA-Z_0-9]*` and a letter such as `é` or
/// `中` is an `INVALID_CHARACTER` in a field name, a `def` name, a `$variable`, an object key
/// or an import alias (exit 3); yq's lexer rejects them too, except in the unquoted path
/// element after a `.`, which [`is_yq_path_element_char`] reads. A quoted name takes any text.
fn is_ident_start_char(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

/// The one definition of "does this character continue a bare identifier": the characters of
/// [`is_ident_start_char`] and the digits. Every identifier scan reads it, so none of them can
/// take a letter the others refuse (#7433, #106).
fn is_ident_continue_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The length of the `()` that `text` starts with, with nothing but blanks and comments inside.
fn empty_parens_len(text: &str) -> Option<usize> {
    let mut rest = text.strip_prefix('(')?;
    loop {
        rest = rest.trim_start_matches(is_program_whitespace);
        match rest.strip_prefix('#') {
            Some(comment) => rest = &comment[comment.find('\n')?..],
            None => break,
        }
    }
    let after = rest.strip_prefix(')')?;
    Some(text.len() - after.len())
}

/// Whether `expr` is one of the metadata getters whose assignment yq refuses
/// (`.a | style = "flow"`: `'|' expects 2 args but there is 1`).
fn yq_is_metadata_getter(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Builtin(
            Builtin::LineComment
                | Builtin::HeadComment
                | Builtin::FootComment
                | Builtin::Style
                | Builtin::Anchor
                | Builtin::Alias
                | Builtin::Tag
                | Builtin::Type,
        )
    )
}

/// yq reads `style()`, `tag()` and the rest of its metadata getters, written with empty
/// parentheses, as an ordinary term when it is assigned to: `.a | style()="flow"` and
/// `.a | style() |= "flow"` select no node and answer their context, as an assignment to a
/// literal does (#9093, v4.53.3). The getter goes through an identity stage, which the
/// evaluator's refusal does not see. Only an assignment's target is rewritten: `del(.a | tag())`
/// and a getter read anywhere else stay the getter.
fn yq_metadata_with_parens(expr: Expr) -> Expr {
    match expr {
        Expr::Paren(inner) => Expr::Paren(Box::new(yq_metadata_with_parens(*inner))),
        Expr::Optional(inner) => Expr::Optional(Box::new(yq_metadata_with_parens(*inner))),
        getter if yq_is_metadata_getter(&getter) => Expr::Pipe(vec![Expr::Identity, getter].into()),
        other => other,
    }
}

/// `with(PATH; UPDATE)` once its arguments are read: a metadata assignment in the update is a stage
/// of the filter, with `PATH` ahead of it (#7069), and any other update is `PATH |= effect`
/// ([`with_update_effect`]). Out of line, like [`Parser::finish_update`], to keep the frame of
/// `parse_with_expr`, which sits in the grammar's recursion, as it was.
#[inline(never)]
fn finish_with(path: Expr, update: &Expr, by_select: bool, own_keys: bool) -> Expr {
    if let Some(stages) = with_meta_stages(&path, update, true, by_select)
        .or_else(|| with_key_rename_stages(&path, update, true, own_keys))
    {
        return stages;
    }
    if let Some(rename) = with_key_node_write(&path, update) {
        return rename;
    }
    let filter = with_update_effect(update);
    Expr::Update {
        path: Box::new(path),
        filter: Box::new(filter),
    }
}

/// `with(PATH | key; . = NAME)`, which renames as `(PATH | key) |= NAME` does (#10265): yq evaluates
/// the right side of either write against the key. The body is that one write, or `. |= NAME`, or
/// `. += "STR"`, and `NAME` is a literal or reads nothing of the key's position.
///
/// `None` for any other path or body.
#[inline(never)]
fn with_key_node_write(path: &Expr, body: &Expr) -> Option<Expr> {
    let is_node = |target: &Expr| matches!(super::eval::unwrap_paren(target), Expr::Identity);
    path.key_node_prefix()?;
    let value = match super::eval::unwrap_paren(body) {
        // `=` takes its right side's last answer and `|=` the first, so a comma is left alone.
        Expr::Assign {
            path: target,
            value,
        } if is_node(target) && !matches!(super::eval::unwrap_paren(value), Expr::Comma(_)) => {
            (**value).clone()
        }
        Expr::Update {
            path: target,
            filter,
        } if is_node(target) => (**filter).clone(),
        Expr::CompoundAssign {
            op: AssignOp::Add,
            path: target,
            value,
        } if is_node(target) && is_string_literal(value) => plus_operand((**value).clone()),
        _ => return None,
    };
    (!reads_where_it_is(&value)).then(|| Expr::MetaAssign {
        target: Box::new(path.clone()),
        slot: MetaSlot::KeyName,
        value: Box::new(value),
        is_update: true,
    })
}

/// The steps of a path that [`with_key_rename_stages`] puts in front of another, or `None` where it
/// has any other step. `selects` admits a `select` that reads values alone, behind a step that names
/// only nodes that are there, and a `..` in front of one.
fn rename_steps(path: &Expr, selects: bool) -> Option<Vec<&Expr>> {
    fn flatten<'e>(path: &'e Expr, out: &mut Vec<&'e Expr>) -> bool {
        match path {
            Expr::Identity => true,
            Expr::Paren(inner) => flatten(inner, out),
            // A pipe of one stage marks a dotless bracket.
            Expr::Pipe(stages) => stages.len() > 1 && stages.iter().all(|step| flatten(step, out)),
            step => {
                out.push(step);
                true
            }
        }
    }
    let is_select = |step: &Expr| matches!(step, Expr::Builtin(Builtin::Select(_)));
    let mut steps = Vec::new();
    let fits = flatten(path, &mut steps)
        && steps.iter().enumerate().all(|(nth, step)| match step {
            Expr::Field(name) => !name.contains(['*', '?']),
            Expr::Index { key: None, .. } => true,
            // yq creates the `[]` a `.[]` steps to behind a `select`, which a rename here cannot.
            Expr::Iterate => !steps[..nth].iter().any(|&step| is_select(step)),
            Expr::RecursiveDescent => selects && steps.get(nth + 1).is_some_and(|&s| is_select(s)),
            Expr::Builtin(Builtin::Select(cond)) => {
                let reads_values = cond.tests_values_alone()
                    || matches!(super::eval::unwrap_paren(cond), Expr::Builtin(Builtin::Has(key))
                        if matches!(super::eval::unwrap_paren(key), Expr::Literal(_)));
                selects
                    && reads_values
                    && nth > 0
                    && (matches!(steps[nth - 1], Expr::Iterate | Expr::RecursiveDescent)
                        || is_select(steps[nth - 1]))
            }
            _ => false,
        });
    fits.then_some(steps)
}

/// yq's `with(PATH; BODY)` and `PATH |= (BODY)` whose body renames a key, as the stages of the filter
/// that keep the document's comments and quoting (#8132): `with(.m; (.old | key) = "new")` is
/// `(.m.old | key) = "new"`. With a `PATH` that names one node by fixed steps the body may hold
/// several stages, each a rename, a write of a literal or a `del`; else it is the one rename. The
/// rename of the node itself goes after the literals that the body writes later, if `own_keys`. A new
/// name is a literal, for `|=` anything read from the key alone, and for `=` below such a `PATH` a
/// path from the node.
///
/// `None` for any other body, which stays an update of the nodes: the key is renamed there too, but
/// the nodes `PATH` names lose their comments and styles.
///
/// `own_keys` takes two more bodies, for [`parse_yq_own_key_writes`]: a rename of the node's own key
/// before writes of literals, and one alone in a `|=` over the members of one collection.
#[inline(never)]
fn with_key_rename_stages(path: &Expr, body: &Expr, in_with: bool, own_keys: bool) -> Option<Expr> {
    fn stages_of<'e>(body: &'e Expr, out: &mut Vec<&'e Expr>) {
        match body {
            Expr::Identity => {}
            Expr::Paren(inner) => stages_of(inner, out),
            Expr::Pipe(stages) => stages.iter().for_each(|stage| stages_of(stage, out)),
            stage => out.push(stage),
        }
    }
    let mut stages = Vec::new();
    stages_of(body, &mut stages);
    if !stages.iter().any(|stage| renamed_key(stage).is_some()) {
        return None;
    }
    // `with` discards what a stage answers, so its first steps and `select`s go on from `PATH`.
    let reads = |stage: &Expr| {
        is_navigation_expr(stage) || matches!(stage, Expr::Builtin(Builtin::Select(_)))
    };
    let lead = stages.iter().take_while(|stage| reads(stage)).count();
    if lead > 0 && !in_with {
        return None;
    }
    let writes = stages.split_off(lead);
    let mut path = vec![path.clone()];
    path.extend(stages.into_iter().cloned());
    let path = Expr::pipe(path);
    let at = rename_steps(&path, true)?;
    let is_fixed = |step: &Expr| matches!(step, Expr::Field(_) | Expr::Index { .. });
    let one_node = at.iter().all(|step| is_fixed(step));
    // `|=` runs its body once per visit, and a mapping two aliases share is visited twice. The members
    // of one collection are visited once each, so a body that only renames their own keys is safe.
    let own_keys_of_one_collection = own_keys
        && matches!(at.split_last(), Some((Expr::Iterate, front))
            if front.iter().all(|step| is_fixed(step)))
        && matches!(writes.as_slice(), [stage]
            if renamed_key(stage).is_some_and(|(prefix, ..)| matches!(prefix, Expr::Identity)));
    if !in_with && !one_node && !own_keys_of_one_collection {
        return None;
    }
    if writes.len() > 1 && !one_node {
        return None;
    }
    let filtered = at
        .iter()
        .any(|step| matches!(step, Expr::Builtin(Builtin::Select(_))));
    // The steps from the document to what `target` names below the body's node.
    let below = |target: &Expr| -> Option<Vec<Expr>> {
        let steps = rename_steps(target, false)?;
        // As in `rename_steps`, for a `select` of the path.
        if filtered && steps.iter().any(|step| matches!(step, Expr::Iterate)) {
            return None;
        }
        Some(at.iter().chain(&steps).map(|&step| step.clone()).collect())
    };
    let written = |target: &Expr| -> Option<Box<Expr>> {
        let steps = below(target)?;
        (steps.len() > at.len()).then(|| Box::new(Expr::pipe(steps)))
    };
    // With `own_keys` a literal can be written to the body's own node too (`with(.a; . = 3)`), short
    // of the document.
    let written_literal = |target: &Expr| -> Option<Box<Expr>> {
        let steps = below(target)?;
        let fits = steps.len() > at.len() || (own_keys && !steps.is_empty());
        fits.then(|| Box::new(Expr::pipe(steps)))
    };
    let writes_literal = |stage: &Expr| match stage {
        Expr::Assign { value, .. } => is_plain_literal(value),
        Expr::Update { filter, .. } => is_plain_literal(filter),
        _ => false,
    };
    let mut rewritten = Vec::with_capacity(writes.len());
    let mut own_rename = None;
    for (nth, &stage) in writes.iter().enumerate() {
        if let Some((prefix, value, is_update)) = renamed_key(stage) {
            let mut target = below(&prefix)?;
            if target.is_empty() {
                return None;
            }
            // Renaming the body's own node leaves nothing at `PATH` for a stage after it, so it goes
            // last. Literals written to the node before that change neither the key nor its new name.
            let goes_last = target.len() == at.len() && nth + 1 < writes.len();
            if goes_last
                && !(own_keys
                    && writes[nth + 1..]
                        .iter()
                        .all(|later| renamed_key(later).is_none() && writes_literal(later)))
            {
                return None;
            }
            target.push(Expr::Builtin(Builtin::Key));
            let value = if matches!(super::eval::unwrap_paren(&value), Expr::Literal(_))
                || (is_update && !reads_where_it_is(&value))
            {
                value
            } else if !is_update
                && one_node
                && !goes_last
                && is_single_static_path(&value)
                // A `.[]` over a missing node makes it a `[]`, which the path cannot be read from.
                && !target.contains(&Expr::Iterate)
            {
                *written(&value)?
            } else {
                return None;
            };
            let rename = Expr::MetaAssign {
                target: Box::new(Expr::pipe(target)),
                slot: MetaSlot::KeyName,
                value: Box::new(value),
                is_update,
            };
            if goes_last {
                own_rename = Some(rename);
            } else {
                rewritten.push(rename);
            }
            continue;
        }
        rewritten.push(match stage {
            Expr::Assign {
                path: target,
                value,
            } if is_plain_literal(value) => Expr::Assign {
                path: written_literal(target)?,
                value: value.clone(),
            },
            Expr::Update {
                path: target,
                filter,
            } if is_plain_literal(filter) => Expr::Update {
                path: written_literal(target)?,
                filter: filter.clone(),
            },
            Expr::Builtin(Builtin::Del(target)) => Expr::Builtin(Builtin::Del(written(target)?)),
            _ => return None,
        });
    }
    rewritten.extend(own_rename);
    Some(Expr::pipe(rewritten))
}

/// The path of the member whose key `stage` renames, the new name, and whether that is a `|=`. The
/// key of the node itself may be written bare in the body of a `with` (`with(.m.old; key = "new")`).
/// There `key += "x"` is `key |= . + "x"`, as [`Parser::finish_compound_assign`] reads `(PATH | key)`.
fn renamed_key(stage: &Expr) -> Option<(Expr, Expr, bool)> {
    let of_node = |target: &Expr| {
        matches!(
            super::eval::unwrap_paren(target),
            Expr::Builtin(Builtin::Key)
        )
    };
    match stage {
        Expr::MetaAssign {
            target,
            slot: MetaSlot::KeyName,
            value,
            is_update,
        } => Some((target.key_node_prefix()?, (**value).clone(), *is_update)),
        Expr::Assign { path, value } if of_node(path) => {
            Some((Expr::Identity, (**value).clone(), false))
        }
        Expr::Update { path, filter } if of_node(path) => {
            Some((Expr::Identity, (**filter).clone(), true))
        }
        Expr::CompoundAssign {
            op: AssignOp::Add,
            path,
            value,
        } if of_node(path) && is_string_literal(value) => {
            Some((Expr::Identity, plus_operand((**value).clone()), true))
        }
        _ => None,
    }
}

fn is_string_literal(expr: &Expr) -> bool {
    matches!(
        super::eval::unwrap_paren(expr),
        Expr::Literal(Literal::String(_))
    )
}

/// `. + value`, the filter that `+= value` updates a key with.
fn plus_operand(value: Expr) -> Expr {
    Expr::Arithmetic {
        op: ArithOp::Add,
        left: Box::new(Expr::Identity),
        right: Box::new(value),
        settle: ArithSettleMemo::default(),
    }
}

/// Whether `expr` reads the position of the node it runs on, or how that node is written.
fn reads_where_it_is(expr: &Expr) -> bool {
    needs_path_context(expr)
        || any_subexpr(expr, &mut |e| {
            matches!(e, Expr::Builtin(b)
                if super::walk::is_cursor_metadata_builtin(b) || matches!(b, Builtin::Tag))
        })
}

/// Whether `expr`, a stage that answers its node ([`answers_the_node`]), renames a key (#8132). The
/// comments that a body writes are placed by path once the filter has run, so they cannot stand
/// beside every rename.
fn renames_a_key(expr: &Expr) -> bool {
    match expr {
        Expr::MetaAssign {
            slot: MetaSlot::KeyName,
            ..
        } => true,
        Expr::Paren(inner) => renames_a_key(inner),
        Expr::Pipe(stages) => stages.iter().any(renames_a_key),
        Expr::Comma(items) => items.iter().any(renames_a_key),
        Expr::As { body, .. } => renames_a_key(body),
        _ => false,
    }
}

/// Whether `expr` builds its value from literals alone, so it reads nothing from the node it is
/// written to (`"new"`, `7`, `[1, 2]`, `{"x": 1}`), a comma of values excepted (#7069).
fn is_plain_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Literal(_) => true,
        Expr::Paren(inner) => is_plain_literal(inner),
        Expr::Array(inner) => match inner.as_ref() {
            Expr::Comma(items) => items.iter().all(is_plain_literal),
            single => is_plain_literal(single),
        },
        Expr::Object(entries) => entries.iter().all(|entry| {
            matches!(entry.key, ObjectKey::Literal(_)) && is_plain_literal(&entry.value)
        }),
        _ => false,
    }
}

/// The value branches and the `(PATH | key)` branches' paths of an assignment target that is a
/// comma mixing the two, as yq reads `(.a, .t | key) = "q"` (a pipe binds tighter than `,`):
/// `.a` and `(.t | key)` (#8140). yq resolves every target first, then writes the value to each
/// value branch and renames the key of each key branch's member.
///
/// `None` keeps the ordinary reading, which writes the value branches and drops the key branches:
///
/// - a target that is not a comma, or a comma with no key branch;
/// - a right side that is not a string, number or boolean literal. yq evaluates the right side once
///   per target, against the document as the earlier targets left it, so one that reads the
///   document (`(.t | key, .u) = .t`) sees a renamed member where a split would not; a `null` (or
///   `~`) name is spelled `~:` or `null:` by yq after the literal's spelling, which a key here
///   does not keep;
/// - a branch, value or key, that is not a chain of fields, indexes that are not negative, and
///   slices (an iteration, a `select`, a `..`, a negative index): such a branch resolves to
///   different nodes once an earlier write has changed the document;
/// - a key branch whose path begins, or is, a value branch's path (`(.t, .t | key)`, `(.m | key,
///   .m.x)`), or a value branch under the renamed member's new name (`(.q, .t | key) = "q"`).
///   The split renames first and then writes, each by path, which is yq's answer only where
///   neither moves what the other's path names.
fn yq_mixed_key_comma(target: &Expr, value: &Expr) -> Option<(Vec<Expr>, Vec<Expr>)> {
    fn branches<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match expr {
            Expr::Paren(inner) => branches(inner, out),
            Expr::Comma(items) => items.iter().for_each(|item| branches(item, out)),
            other => out.push(other),
        }
    }
    // The names a chain steps by before its first slice, or `None` for a branch that is not such a
    // chain. A step past a slice lands on yq's copy of the slice, so it names nothing here.
    fn chain(expr: &Expr, out: &mut Vec<String>, sliced: &mut bool) -> bool {
        match expr {
            Expr::Field(name) => {
                if !*sliced {
                    out.push(name.clone());
                }
                true
            }
            Expr::Index { idx, .. } if *idx >= 0 => {
                if !*sliced {
                    out.push(idx.to_string());
                }
                true
            }
            Expr::Slice { .. } => {
                *sliced = true;
                true
            }
            Expr::Paren(inner) => chain(inner, out, sliced),
            Expr::Pipe(stages) => stages.iter().all(|stage| chain(stage, out, sliced)),
            _ => false,
        }
    }
    let name = match super::eval::unwrap_paren(value) {
        Expr::Literal(Literal::String(text)) => text.to_string(),
        Expr::Literal(Literal::NumberLiteral(_, text)) => text.clone(),
        Expr::Literal(Literal::Int(n)) => n.to_string(),
        Expr::Literal(Literal::Bool(b)) => b.to_string(),
        _ => return None,
    };
    let mut all = Vec::new();
    branches(target, &mut all);
    if all.len() < 2 {
        return None;
    }
    let (mut values, mut keys) = (Vec::new(), Vec::new());
    let (mut written, mut renamed) = (Vec::new(), Vec::new());
    for branch in all {
        let (path, is_key) = match branch.key_node_prefix() {
            Some(prefix) => (prefix, true),
            None => (branch.clone(), false),
        };
        let (mut names, mut sliced) = (Vec::new(), false);
        if !chain(&path, &mut names, &mut sliced) {
            return None;
        }
        if is_key {
            keys.push(path);
            renamed.push(names);
        } else {
            values.push(path);
            written.push(names);
        }
    }
    let crossed = renamed.iter().any(|key| {
        let mut new_member = key.clone();
        new_member.pop();
        new_member.push(name.clone());
        written
            .iter()
            .any(|path| path.starts_with(key) || path.starts_with(&new_member))
    });
    (!keys.is_empty() && !crossed).then_some((values, keys))
}

/// yq's `with(PATH; BODY)` and `PATH |= (BODY)` whose body assigns metadata, as the pipe-stage
/// form that already works (#7069): every stage of the body with `PATH` put in front of its target,
/// in the same order. `with(.a.b; . = "new" | . style="double")` is `.a.b = "new" | .a.b
/// style="double"`, and `with(.a; .b line_comment="x")` is `.a.b line_comment="x"`; yq answers the same
/// for both spellings, whether `PATH` exists or not (a missing one is created by the write, as `|=`
/// creates it).
///
/// A metadata write is resolved against the document a pipe stage sees, so it only works as a stage
/// of the filter, and not inside the body of an update. The other stages of the body are (#9337):
///
/// - an `=` or a `|=` of a literal, a `sort_keys` or a `map_values` (#9221), with `PATH` in front;
/// - any other write to the node, as an update of its own (`PATH |= (.m = key)`);
/// - a `select` before nothing but comments, styles and anchors (up to the last metadata
///   write, when its condition reads no cursor metadata or `tag` if later stages follow), or a
///   `tag` write (or mix with `shows_only` writes) when no stage follows and the condition reads
///   neither, which a path may hold;
/// - in a `with` alone, which discards what a stage answers: a navigation, which `PATH` goes on
///   by, and whatever follows the last metadata write;
/// - in a `with` alone, a `select` before other writes too, and in either form a `select` in `PATH`
///   itself ([`with_filtered_meta_stages`]);
/// - in an update (`|=`), trailing stages that keep the node ([`answers_the_node`] with `select`
///   allowed, no recursive delete or bare `.` replacement of the node, no `setpath`/`delpaths`, no
///   cursor metadata or `tag` read, and after a `tag` or `explode` only a single `select`).
///
/// A metadata write's own right side is read at `PATH` ([`meta_value_at`]). `PATH` has to be
/// navigation with no comma, and may hold a `select`. `None` for any other body (it keeps the update), and for one with no
/// metadata assignment in it.
pub(crate) fn with_meta_stages(
    path: &Expr,
    body: &Expr,
    in_with: bool,
    by_select: bool,
) -> Option<Expr> {
    fn names_one_node_or_many(expr: &Expr) -> bool {
        match expr {
            Expr::Comma(_) => false,
            Expr::Paren(inner) | Expr::Optional(inner) => names_one_node_or_many(inner),
            Expr::Pipe(stages) => stages.iter().all(names_one_node_or_many),
            _ => true,
        }
    }
    fn stages_of<'e>(body: &'e Expr, out: &mut Vec<&'e Expr>) {
        match body {
            Expr::Paren(inner) => stages_of(inner, out),
            Expr::Pipe(stages) => stages.iter().for_each(|stage| stages_of(stage, out)),
            stage => out.push(stage),
        }
    }
    let steps_on = |expr: &Expr| is_navigation_expr(expr) && names_one_node_or_many(expr);
    if !steps_on(path) && !by_select {
        return None;
    }
    let mut stages = Vec::new();
    stages_of(body, &mut stages);
    // The writes of a comma that ends the body are made in turn, as a pipe of them is.
    if let Some(Expr::Comma(writes)) = stages.last().copied() {
        let mut in_turn = Vec::new();
        for write in writes {
            stages_of(write, &mut in_turn);
        }
        if in_turn
            .iter()
            .all(|stage| metadata_slot(stage).is_some() || answers_the_node(stage, false))
        {
            stages.pop();
            stages.append(&mut in_turn);
        }
    }
    // A `select` in the path (`with(.m[] | select(.n == 1); ...)`) filters the body's nodes (#7069).
    if !steps_on(path) {
        let mut all = Vec::new();
        stages_of(path, &mut all);
        let from_path = all.len();
        all.append(&mut stages);
        return with_filtered_meta_stages(Expr::Identity, &all, from_path, in_with, false)
            .map(|stages| Expr::pipe(stages.into_iter().map(yq_body_style).collect()));
    }
    let last_metadata = stages
        .iter()
        .rposition(|stage| metadata_slot(stage).is_some())?;
    // The stages run over every node in turn, where yq runs the body on one node after the other.
    // Only a climb sees what that did to the others.
    let climbs = stages.len() > 1 && stages.iter().any(|stage| super::eval::reads_parent(stage));
    let mut at = path.clone();
    let mut filtered = false;
    let mut rewritten = Vec::with_capacity(stages.len());
    let meta_targets_below_dot = stages[..=last_metadata].iter().any(|s| {
        matches!(
            s,
            Expr::MetaAssign {
                target: mt,
                slot,
                ..
            } if *slot != MetaSlot::KeyName
                && !matches!(super::eval::unwrap_paren(mt), Expr::Identity)
        )
    });
    for (nth, &stage) in stages.iter().enumerate() {
        let order_shows = climbs && !is_single_static_path(&at);
        let tail_write_unsafe = |target: &Expr| {
            !in_with
                && nth > last_metadata
                && ((meta_targets_below_dot && super::eval::yq_del_names_input(target))
                    || stages[..=last_metadata].iter().any(|s| match s {
                        Expr::MetaAssign {
                            slot: MetaSlot::Explode,
                            ..
                        } => true,
                        Expr::MetaAssign {
                            target: mt,
                            slot: MetaSlot::Tag,
                            ..
                        } => super::eval::unwrap_paren(mt) == super::eval::unwrap_paren(target),
                        _ => false,
                    }))
        };
        match stage {
            Expr::Identity => {}
            Expr::MetaAssign {
                target,
                slot,
                value,
                is_update,
            } if *slot != MetaSlot::KeyName => {
                let (value, is_update) = if is_plain_literal(value) {
                    (value.as_ref().clone(), *is_update)
                } else if order_shows {
                    return None;
                } else if *is_update {
                    (value.as_ref().clone(), true)
                } else {
                    meta_value_at(&at, target, value)?
                };
                rewritten.push(Expr::MetaAssign {
                    target: Box::new(path_under(&at, target)),
                    slot: *slot,
                    value: Box::new(value),
                    is_update,
                });
            }
            Expr::Assign {
                path: target,
                value,
            } if !filtered && is_plain_literal(value) && !tail_write_unsafe(target) => {
                rewritten.push(Expr::Assign {
                    path: Box::new(path_under(&at, target)),
                    value: value.clone(),
                });
            }
            Expr::Update {
                path: target,
                filter,
            } if !filtered && is_plain_literal(filter) && !tail_write_unsafe(target) => {
                rewritten.push(Expr::Update {
                    path: Box::new(path_under(&at, target)),
                    filter: filter.clone(),
                });
            }
            // yq sorts the node it is given (#9221).
            Expr::Builtin(Builtin::SortKeys(Some(target))) if !filtered => {
                rewritten.push(Expr::Builtin(Builtin::SortKeys(Some(Box::new(
                    path_under(&at, target),
                )))));
            }
            // yq's `map_values(f)` is `.[] |= f`, and `f` reads only the value it is given (#9221).
            Expr::Builtin(Builtin::MapValues(filter)) if !filtered => {
                rewritten.push(Expr::Update {
                    path: Box::new(path_under(&at, &Expr::Iterate)),
                    filter: filter.clone(),
                });
            }
            // The node is gone for the stages after it.
            Expr::Builtin(Builtin::Del(target)) if super::eval::yq_del_names_input(target) => {
                return None
            }
            write
                if !filtered
                    && answers_the_node(write, false)
                    && !renames_a_key(write)
                    && !order_shows
                    && (in_with
                        || nth < last_metadata
                        || update_meta_tail_keeps_paths(
                            &stages[..=last_metadata],
                            &stages[nth..],
                        )) =>
            {
                rewritten.push(Expr::Update {
                    path: Box::new(at.clone()),
                    filter: Box::new(with_update_effect(write)),
                });
            }
            step if in_with && nth < last_metadata && steps_on(step) => at = path_under(&at, step),
            // A metadata write's path cannot hold a `select` that climbs.
            Expr::Builtin(Builtin::Select(cond))
                if nth < last_metadata && !super::eval::reads_parent(stage) && {
                    let no_tail = last_metadata + 1 == stages.len();
                    let reads_meta = super::walk::any_subexpr(cond, &mut |e| {
                        matches!(
                            e,
                            Expr::Builtin(b)
                                if super::walk::is_cursor_metadata_builtin(b)
                                    || matches!(b, Builtin::Tag)
                        )
                    });
                    (no_tail || !reads_meta)
                        && stages[nth + 1..=last_metadata].iter().all(|s| {
                            metadata_slot(s).is_some_and(|slot| {
                                shows_only(slot)
                                    || (slot == MetaSlot::Tag && no_tail && !reads_meta)
                            })
                        })
                } =>
            {
                at = path_under(&at, stage);
                filtered = true;
            }
            Expr::Builtin(Builtin::Select(_)) if by_select && in_with && nth < last_metadata => {
                let rest =
                    with_filtered_meta_stages(at.clone(), &stages[nth..], 0, true, at != *path)?;
                rewritten.extend(rest);
                break;
            }
            _ if nth > last_metadata
                && !order_shows
                && (in_with
                    || update_meta_tail_keeps_paths(&stages[..=last_metadata], &stages[nth..])) =>
            {
                let rest: Vec<Expr> = stages[nth..].iter().map(|&stage| stage.clone()).collect();
                rewritten.push(Expr::Update {
                    path: Box::new(at.clone()),
                    filter: Box::new(with_update_effect(&Expr::pipe(rest))),
                });
                break;
            }
            _ => return None,
        }
    }
    Some(Expr::pipe(
        rewritten.into_iter().map(yq_body_style).collect(),
    ))
}

/// The steps of a path, for telling two paths apart: a field by its name, any other step as `None`.
type NodeSteps<'e> = Vec<Option<&'e str>>;

/// The steps from a node to what `expr` names, `None` where `expr` is not navigation by steps.
fn node_steps(expr: &Expr) -> Option<NodeSteps<'_>> {
    match expr {
        Expr::Identity => Some(Vec::new()),
        Expr::Field(name) => Some(vec![(!name.contains(['*', '?'])).then_some(name.as_str())]),
        Expr::Index { .. } | Expr::Iterate => Some(vec![None]),
        Expr::Paren(inner) | Expr::Optional(inner) => node_steps(inner),
        Expr::Pipe(stages) => {
            let steps: Option<Vec<_>> = stages.iter().map(node_steps).collect();
            Some(steps?.concat())
        }
        _ => None,
    }
}

/// [`node_steps`] from the node that `base` steps to.
fn steps_below<'e>(base: &[Option<&'e str>], expr: &'e Expr) -> Option<NodeSteps<'e>> {
    Some([base, node_steps(expr)?.as_slice()].concat())
}

/// Whether the path `at` names only nodes that are there: it is `.`, or ends in `.[]` or a `select`.
fn names_nodes_there(at: &Expr) -> bool {
    match at {
        Expr::Pipe(stages) => stages.last().is_some_and(names_nodes_there),
        Expr::Builtin(Builtin::Select(_)) => true,
        step => matches!(step, Expr::Identity | Expr::Iterate),
    }
}

/// Whether one of the paths `a` and `b` may lie on the other.
fn steps_meet(a: &[Option<&str>], b: &[Option<&str>]) -> bool {
    a.iter()
        .zip(b)
        .all(|(a, b)| a.is_none() || b.is_none() || a == b)
}

/// The paths `expr` reads below the node at `base`: the node itself where its spelling does not say.
fn push_node_reads<'e>(base: &[Option<&'e str>], expr: &'e Expr, out: &mut Vec<NodeSteps<'e>>) {
    if let Some(steps) = steps_below(base, expr) {
        out.push(steps);
        return;
    }
    match expr {
        Expr::Literal(_) | Expr::Builtin(Builtin::Key) => {}
        Expr::Paren(inner) | Expr::Optional(inner) => push_node_reads(base, inner, out),
        Expr::Compare { left, right, .. }
        | Expr::Arithmetic { left, right, .. }
        | Expr::And(left, right)
        | Expr::Or(left, right) => {
            push_node_reads(base, left, out);
            push_node_reads(base, right, out);
        }
        // What follows the steps a pipe starts with reads only what they gave it.
        Expr::Pipe(stages) => {
            let steps: Vec<_> = stages.iter().map_while(node_steps).collect();
            if steps.is_empty() {
                push_node_reads(base, &stages[0], out);
            } else {
                out.push([base, steps.concat().as_slice()].concat());
            }
        }
        Expr::Builtin(Builtin::Has(key)) => {
            let mut read = base.to_vec();
            if let Expr::Literal(Literal::String(name)) = super::eval::unwrap_paren(key) {
                read.push(Some(name.as_str()));
            }
            out.push(read);
        }
        _ => out.push(base.to_vec()),
    }
}

/// The target of the write `stage`, and the value it puts there where that is read from the node.
fn write_target(stage: &Expr) -> Option<(&Expr, Option<&Expr>)> {
    match stage {
        Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. } => {
            Some((path, Some(value)))
        }
        Expr::Update { path, .. } | Expr::Builtin(Builtin::Del(path)) => Some((path, None)),
        _ => None,
    }
}

/// Whether `stage` is a write to the node at `base` that neither replaces nor copies a node whose
/// metadata was written (`marked`), which is placed once the filter has run, so a copy lacks it,
/// nor puts a node below itself, a copy yq still changes.
fn write_leaves_marks(
    base: &[Option<&str>],
    stage: &Expr,
    marked: &[NodeSteps<'_>],
) -> Option<bool> {
    let (target, value) = write_target(stage)?;
    let steps = steps_below(base, target)?;
    let mut reads = Vec::new();
    if let Some(value) = value {
        push_node_reads(base, value, &mut reads);
    }
    let below_itself = value
        .and_then(|value| steps_below(base, value))
        .is_some_and(|read| read.len() < steps.len() && steps_meet(&read, &steps));
    let touches = |mark: &NodeSteps<'_>| {
        (steps.len() <= mark.len() && steps_meet(&steps, mark))
            || reads.iter().any(|read| steps_meet(read, mark))
    };
    Some(!below_itself && !marked.iter().any(touches))
}

/// [`with_meta_stages`] from a `select` on, where writes stand between it and the last metadata
/// write (#7069). The first `from_path` of `stages` are the path's own.
/// yq asks the `select` once, before the writes, where each stage of the filter asks it again. So a
/// write to a path no `select` reads is a stage with the `select` in its path, and at the first
/// write that one does read, the metadata writes after it go first, as they change no value: they
/// are of a literal, at the path written or above it, so they create no key out of turn. `None`
/// where the order of the stages would show.
#[inline(never)]
fn with_filtered_meta_stages(
    mut at: Expr,
    stages: &[&Expr],
    from_path: usize,
    in_with: bool,
    // Whether the body has stepped to several nodes at once.
    mut fans_out: bool,
) -> Option<Vec<Expr>> {
    let last = stages
        .iter()
        .rposition(|stage| metadata_slot(stage).is_some())?;
    let tail = &stages[last + 1..];
    let only_selects = |stage: &&Expr| matches!(stage, Expr::Builtin(Builtin::Select(_)));
    // Where that write is the only one, a `select` may read how a node is written, and its tag.
    let shows = tail.is_empty()
        && metadata_slot(stages[last]).is_some_and(shows_only)
        && stages[from_path..last].iter().all(only_selects);
    let reads_metadata = |stage: &&Expr| {
        any_subexpr(stage, &mut |e| {
            matches!(e, Expr::Builtin(b)
                if super::walk::is_cursor_metadata_builtin(b) || matches!(b, Builtin::Tag))
        })
    };
    if stages.iter().any(|stage| super::eval::reads_parent(stage))
        || (!shows && stages.iter().any(reads_metadata))
        || !(in_with || tail.is_empty() || update_meta_tail_keeps_paths(&stages[..=last], tail))
    {
        return None;
    }
    let (mut base, mut reads) = (NodeSteps::new(), Vec::new());
    let (mut marked, mut deleted) = (Vec::<NodeSteps<'_>>::new(), Vec::<NodeSteps<'_>>::new());
    let mut out = Vec::new();
    let key = Expr::Builtin(Builtin::Key);
    let meta_write = |at: &Expr, target: &Expr, slot, value, is_update| Expr::MetaAssign {
        target: Box::new(path_under(at, target)),
        slot,
        value: Box::new(value),
        is_update,
    };
    let update = |at: &Expr, writes: &Expr| Expr::Update {
        path: Box::new(at.clone()),
        filter: Box::new(with_update_effect(writes)),
    };
    // The write a `select` reads, which goes last, with the tail, and its path.
    let mut hoisted: Option<(Expr, NodeSteps<'_>)> = None;
    for (nth, &stage) in stages[..=last].iter().enumerate() {
        if hoisted.is_some() && metadata_slot(stage).is_none() {
            return None;
        }
        if let Expr::Builtin(Builtin::Select(cond)) = stage {
            let there = names_nodes_there(&at);
            if holds_a_write(cond) || (!there && reads_metadata(&stage)) {
                return None;
            }
            // yq creates the node it asks a `select` about, whatever that answers.
            if !there {
                out.push(update(&at, &Expr::Identity));
            }
            push_node_reads(&base, cond, &mut reads);
            at = path_under(&at, stage);
            continue;
        }
        if let Some(steps) = node_steps(stage) {
            if !in_with && nth >= from_path && !steps.is_empty() {
                return None;
            }
            fans_out |= nth >= from_path && !names_one_node(stage);
            base.extend(steps);
            at = path_under(&at, stage);
            continue;
        }
        let target = match stage {
            Expr::MetaAssign { target, .. } => target.as_ref(),
            stage => write_target(stage)?.0,
        };
        let steps = steps_below(&base, target)?;
        let read_by_select = reads.iter().any(|read| steps_meet(read, &steps));
        let gone = deleted.iter().any(|gone| steps_meet(gone, &steps));
        if nth < from_path || (gone && hoisted.is_none()) {
            return None;
        }
        if let Expr::MetaAssign {
            slot,
            value,
            is_update,
            ..
        } = stage
        {
            if hoisted.as_ref().is_some_and(|(_, written)| {
                steps.len() > written.len()
                    || !steps_meet(&steps, written)
                    || steps[base.len()..].contains(&None)
                    || !(shows_only(*slot) && is_plain_literal(value))
            }) {
                return None;
            }
            // JSON output shows the type of each node written, so a tag is the one metadata write.
            let retypes = *slot == MetaSlot::Tag
                && !read_by_select
                && nth + 1 == stages.len()
                && marked.is_empty();
            if !(shows_only(*slot) || retypes) {
                return None;
            }
            let (value, is_update) = if *is_update || is_plain_literal(value) {
                (value.as_ref().clone(), *is_update)
            } else if names_one_node(&at) && (node_steps(value).is_some() || **value == key) {
                (path_under(&at, value), false)
            } else if !fans_out && **value == key {
                meta_value_at(&at, target, value)?
            } else {
                // yq reads the first node's value for all of a body's, and none for a missing one.
                return None;
            };
            out.push(meta_write(&at, target, *slot, value, is_update));
            marked.push(steps);
            continue;
        }
        write_leaves_marks(&base, stage, &marked).filter(|&fits| fits)?;
        let deletes = matches!(stage, Expr::Builtin(Builtin::Del(_)));
        if deletes && (read_by_select || steps == base) {
            return None;
        }
        if !read_by_select {
            out.push(update(&at, stage));
            if deletes {
                deleted.push(steps);
            }
            continue;
        }
        if matches!(stage, Expr::Assign { value, .. }
            if !matches!(super::eval::unwrap_paren(value), Expr::Literal(_)))
        {
            return None;
        }
        hoisted = Some((stage.clone(), steps));
    }
    let (mut writes, _): (Vec<_>, Vec<_>) = hoisted.into_iter().unzip();
    writes.extend(tail.iter().map(|&stage| stage.clone()));
    if !writes.is_empty() {
        out.push(update(&at, &Expr::pipe(writes)));
    }
    // yq creates the `[]` a `.[]` steps to behind a `select`, which a write here cannot.
    let creates = out.iter().any(|write| {
        matches!(write, Expr::MetaAssign { target, .. } if super::eval::iterates_after_select(target))
    });
    let tail_fits = tail.iter().all(|stage| {
        matches!(stage, Expr::Identity | Expr::Builtin(Builtin::Select(_)))
            || write_leaves_marks(&base, stage, &marked) == Some(true)
    });
    (!creates && tail_fits).then_some(out)
}

/// Whether the trailing stages `rest` of an update body (`|=`) leave every metadata target from
/// `before` where `meta_apply` expects it and do not read pre-apply metadata or `tag` values.
fn update_meta_tail_keeps_paths(before: &[&Expr], rest: &[&Expr]) -> bool {
    fn replaces_or_deletes_target(s: &Expr) -> bool {
        match s {
            Expr::Builtin(Builtin::Del(t)) => super::eval::yq_del_names_input(t),
            Expr::Builtin(Builtin::SetPath(..) | Builtin::DelPaths(_)) => true,
            Expr::Assign { path, .. }
            | Expr::Update { path, .. }
            | Expr::CompoundAssign { path, .. }
            | Expr::AlternativeAssign { path, .. } => super::eval::yq_del_names_input(path),
            Expr::Paren(inner) => replaces_or_deletes_target(inner),
            Expr::Pipe(stages) => stages.iter().any(replaces_or_deletes_target),
            Expr::As { expr, body, .. } => {
                replaces_or_deletes_target(expr) || replaces_or_deletes_target(body)
            }
            Expr::YqAsWithOuter(b) => {
                replaces_or_deletes_target(&b.expr)
                    || replaces_or_deletes_target(&b.body)
                    || replaces_or_deletes_target(&b.outer)
            }
            Expr::Comma(items) => items.iter().any(replaces_or_deletes_target),
            _ => false,
        }
    }
    let reads_meta_or_tag = rest.iter().any(|s| {
        super::walk::any_subexpr(s, &mut |e| {
            matches!(
                e,
                Expr::Builtin(b)
                    if matches!(b, Builtin::Tag) || super::walk::is_cursor_metadata_builtin(b)
            )
        })
    });
    if reads_meta_or_tag {
        return false;
    }
    let only_select = matches!(
        rest,
        [single] if matches!(super::eval::unwrap_paren(single), Expr::Builtin(Builtin::Select(_)))
    );
    let retypes = before
        .iter()
        .any(|s| matches!(metadata_slot(s), Some(MetaSlot::Tag | MetaSlot::Explode)));
    rest.iter()
        .all(|s| answers_the_node(s, true) && !renames_a_key(s))
        && !rest.iter().copied().any(replaces_or_deletes_target)
        && (!retypes || only_select)
}

/// The slot a metadata assignment writes, or `None` for any other stage, a key rename included.
fn metadata_slot(stage: &Expr) -> Option<MetaSlot> {
    match stage {
        Expr::MetaAssign { slot, .. } if *slot != MetaSlot::KeyName => Some(*slot),
        _ => None,
    }
}

/// Whether a write to `slot` changes how a node is written and not its value.
fn shows_only(slot: MetaSlot) -> bool {
    matches!(
        slot,
        MetaSlot::LineComment
            | MetaSlot::HeadComment
            | MetaSlot::FootComment
            | MetaSlot::Comments
            | MetaSlot::Style
            | MetaSlot::Anchor
    )
}

/// `expr`, read from the nodes `at` names, as one flat pipe of steps, as the parser reads `.a.b.c`
/// (`.a[0]` then `.x` is `.a[0].x`). With no step at all it is `.`.
fn path_under(at: &Expr, expr: &Expr) -> Expr {
    let mut steps = Vec::new();
    for part in [at, expr] {
        match part {
            Expr::Identity => {}
            Expr::Pipe(inner) => steps.extend(inner.iter().cloned()),
            other => steps.push(other.clone()),
        }
    }
    if steps.is_empty() {
        return Expr::Identity;
    }
    Expr::pipe(steps)
}

/// Whether `at` names at most one node: fixed steps, or `.`, with or without a `select`.
fn names_one_node(at: &Expr) -> bool {
    match at {
        Expr::Identity | Expr::Builtin(Builtin::Select(_)) => true,
        Expr::Paren(inner) | Expr::Optional(inner) => names_one_node(inner),
        Expr::Pipe(stages) => stages.iter().all(names_one_node),
        step => is_single_static_path(step),
    }
}

/// The right side `value` of a metadata `=` to `target`, where the body it stands in runs on the
/// nodes `at` names, for a write made from the document, and whether that write is a `|=` (#9337).
///
/// One node is read from the document (`.a.n line_comment = (.a | key)`). Of several, each has its
/// own value, so the write is a `|=`, whose right side runs on each target, and climbs from there to
/// the body's node (`.m[].n line_comment |= (parent | key)`). `None` where the steps from that node
/// to the target cannot be counted.
fn meta_value_at(at: &Expr, target: &Expr, value: &Expr) -> Option<(Expr, bool)> {
    fn each(at: &Expr, value: &Expr) -> Expr {
        match value {
            Expr::Paren(inner) => each(at, inner),
            // A union's members are read one by one, so each keeps its own path.
            Expr::Comma(items) => Expr::Comma(items.iter().map(|item| each(at, item)).collect()),
            value => path_under(at, value),
        }
    }
    fn levels(target: &Expr) -> Option<usize> {
        match target {
            Expr::Identity => Some(0),
            Expr::Field(_) | Expr::Index { .. } => Some(1),
            Expr::Paren(inner) | Expr::Optional(inner) => levels(inner),
            Expr::Pipe(steps) => steps.iter().map(levels).sum(),
            _ => None,
        }
    }
    if is_single_static_path(at) {
        return Some((each(at, value), false));
    }
    let climb = vec![Expr::Builtin(Builtin::Parent); levels(target)?];
    Some((
        if climb.is_empty() {
            value.clone()
        } else {
            each(&Expr::Pipe(climb.into()), value)
        },
        true,
    ))
}

/// What yq's `with(path; update)` keeps of `update` (#4206): the in-place changes its assignments
/// make, applied to the node `path` names, and nothing else. yq runs `update` with each node as
/// its context and discards the value of whatever is not an assignment, so `. = 2 | . + 1`
/// leaves the node `2`, `.c = 2, .d = 3` applies both, and `select(.a == 2) | .b = 9` writes only
/// where the select passes. The result is an expression that takes the node and answers it
/// changed:
///
/// - an assignment is itself, a key rename included (#8132), and so is a `del(...)`, `delpaths(...)`
///   (#6840), `setpath(...)` (#9105), `sort_keys(...)` or `map_values(...)` (#9221), which changes the
///   node in place;
/// - a comma applies each part in turn;
/// - `select(f) | rest` is `if f then <rest> else . end`, so a failing select leaves the node;
/// - a navigation then `rest` (`.b | .c = 1`, `.[] | select(..) | ..`) is `nav |= <rest>`, which
///   writes through to the document, creating a missing path as yq does;
/// - a value built around writes (`[.z = 1]`, `(.z = 1) // 2`) is those writes ([`operand_writes`]);
/// - an assignment then `rest` runs `rest` on the changed node;
/// - anything else (a value-producing stage, whose output yq discards) is `.`.
pub(super) fn with_update_effect(update: &Expr) -> Expr {
    with_update_effect_in(update, true)
}

/// [`with_update_effect`], where `setpath_writes` is false once a pipe of the body has fanned out
/// (#9105) and the nodes that reach a `setpath` cannot be counted ([`yq_setpath_fanned_prefix`]): yq
/// refuses a `setpath` that more than one node reaches, which `nav |= ...` cannot say, so such a
/// `setpath` keeps the discarded reading it had before and writes nothing.
fn with_update_effect_in(update: &Expr, setpath_writes: bool) -> Expr {
    match update {
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::MetaAssign {
            slot: MetaSlot::KeyName,
            ..
        } => update.clone(),
        // #6840: a delete changes the node in place, as an assignment does (`with(.a; del(.x))`
        // removes `x`), so it is kept and not evaluated for its discarded value.
        Expr::Builtin(builtin) if writes_its_input(builtin) => update.clone(),
        // #9105: so does yq's `setpath`, which writes the node it is given (`with(.a;
        // setpath(["q"]; 1))` adds `q`). Behind a `.` stage, which `eval::may_be_a_with_body`
        // reads as a `with` body, so its targets run first to last as yq's `with` runs them,
        // where a bare `L |= setpath(..)` runs last to first as yq's `|=` does (#8209).
        Expr::Builtin(Builtin::SetPath(..)) if setpath_writes => {
            Expr::pipe(vec![Expr::Identity, update.clone()])
        }
        Expr::Paren(inner) => with_update_effect_in(inner, setpath_writes),
        Expr::Comma(items) => Expr::pipe(
            items
                .iter()
                .map(|item| with_update_effect_in(item, setpath_writes))
                .collect(),
        ),
        Expr::Pipe(stages) => with_update_pipe_effect(stages, setpath_writes),
        // `SRC as $v | rest`: the binding is kept, and `rest` contributes its changes (`.b as $v |
        // .z = $v` writes `z`), once for each value of SRC (#7094); SRC itself is evaluated, so
        // its errors still count.
        Expr::As { expr, var, body } => {
            with_binding_effect(expr, var, with_update_effect_in(body, setpath_writes))
        }
        discarded => {
            let mut writes = Vec::new();
            if !operand_writes(discarded, true, &mut writes) || writes.is_empty() {
                return with_discarded_stage(discarded);
            }
            // None of `writes` is a `setpath`, so `setpath_writes` does not matter.
            Expr::pipe(writes.into_iter().map(with_update_effect).collect())
        }
    }
}

/// The writes that yq makes while it evaluates a value a `with` body discards (`(.z = 1) // 2`,
/// `[.z = 1]`, `{"k": (.z = 1)}`, `(.x = 7) == 1`), in the order it makes them (#10049). `false` where
/// `expr` holds anything but such writes and literals, so nothing it reads or raises is lost.
///
/// `many` is false for an operand of `==`: yq evaluates the right one once for each output of the
/// left, so a union on the left (`(.x += 1, 3) == (.y += 1)`) repeats the write on the right. The
/// right side of `//` holds no write, since it runs only where the left is falsy. An object of
/// several entries is left out, as `{"l": 1, "k": (.x = .)}` is an error in yq.
fn operand_writes<'e>(expr: &'e Expr, many: bool, writes: &mut Vec<&'e Expr>) -> bool {
    match expr {
        Expr::Literal(_) => true,
        Expr::Paren(inner) => operand_writes(inner, many, writes),
        Expr::Array(inner) => operand_writes(inner, true, writes),
        Expr::Comma(items) if many => items.iter().all(|item| operand_writes(item, many, writes)),
        Expr::Object(entries) => {
            entries.len() <= 1
                && entries.iter().all(|entry| {
                    matches!(entry.key, ObjectKey::Literal(_))
                        && operand_writes(&entry.value, many, writes)
                })
        }
        Expr::Compare {
            op: CompareOp::Eq,
            left,
            right,
        } => operand_writes(left, false, writes) && operand_writes(right, false, writes),
        Expr::Alternative(left, right) => {
            operand_writes(left, many, writes) && {
                let on_the_left = writes.len();
                operand_writes(right, many, writes) && writes.len() == on_the_left
            }
        }
        write if writes_the_node_once(write) => {
            writes.push(write);
            true
        }
        _ => false,
    }
}

/// Whether `expr` is a write, or a pipe of them, that answers the one node it is given
/// ([`operand_writes`]). A metadata write is none: it is a stage of the filter ([`with_meta_stages`]).
fn writes_the_node_once(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => writes_the_node_once(inner),
        Expr::Pipe(stages) => !stages.is_empty() && stages.iter().all(writes_the_node_once),
        Expr::Builtin(builtin) if !writes_its_input(builtin) => false,
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::Builtin(_) => !any_subexpr(expr, &mut |e| matches!(e, Expr::MetaAssign { .. })),
        _ => false,
    }
}

/// Whether yq's `builtin` changes the node it is given and passes it on, whatever reaches it:
/// `del`, `delpaths` (#6840), `sort_keys` and `map_values` (#9221). `map`, `with_entries`, `sort` and
/// the like build a new node, and `setpath` writes only where one node reaches it (#9105).
fn writes_its_input(builtin: &Builtin) -> bool {
    matches!(
        builtin,
        Builtin::Del(_) | Builtin::DelPaths(_) | Builtin::SortKeys(_) | Builtin::MapValues(_)
    )
}

/// Whether `expr` holds a write to the node it is given, anywhere inside it (#9334).
pub(super) fn holds_a_write(expr: &Expr) -> bool {
    super::walk::any_subexpr(expr, &mut |e| match e {
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::Builtin(Builtin::SetPath(..)) => true,
        Expr::Builtin(builtin) => writes_its_input(builtin),
        _ => false,
    })
}

/// The variable [`with_binding_effect`] folds over. Its name cannot be written in a filter, so it
/// shadows nothing a user wrote.
pub(crate) const WITH_BINDING_BOX: &str = "// with binding box";

/// Whether a binding's source names at most one node by fixed steps (`.`, `.a.b`, `.l[3]`, `$x`, a
/// literal): [`with_binding_effect`] keeps such a binding as written, so its value keeps the node it
/// was read from.
fn binds_one_fixed_value(source: &Expr) -> bool {
    matches!(source, Expr::Identity | Expr::Var(_) | Expr::Literal(_))
        || is_single_static_path(source)
}

/// [`with_update_effect`] for `SRC as $v | rest`, given `rest`'s `effect` (#7094). yq binds each
/// value of SRC in turn and every value's writes land on the same node, so `.x[] as $v | .y = $v`
/// leaves the last value and `.y += $v` adds them all. That is a fold of `effect` over SRC's
/// values, each boxed in an array so that SRC is evaluated once, by the binding yq would run:
///
/// ```text
/// reduce ([SRC as $v | [$v]] | .[]) as $m (.; ($m | .[]) as $v | effect)
/// ```
///
/// An empty source keeps its meaning: yq's binding then runs its body once with `$v` *unbound*
/// (`.[$v] = 1` writes every key, `$v | tostring` is `null`), so the boxes are `[[]]`, and the fold's
/// one step binds from the empty box, which runs `effect` once with `$v` unbound in turn. A key the
/// source does not find binds nothing, so it leaves no box. `effect` is written once, so chained
/// bindings stay linear in size (copying it for the one-value case doubled the filter at each
/// `as`). A source that names at most one node by fixed steps ([`binds_one_fixed_value`]), and an
/// `effect` that writes nothing, keep the plain binding.
///
/// The values are SRC's as the node stood before the first write. yq copies each bound node when
/// its turn comes, so a write to a node a *later* value is bound to (`.x[] as $v | .x[1] = 9 |
/// .y += [$v]`) is seen there and not here, and a boxed value loses its comment and tag unless
/// `effect` is one write that copies it (#9166): both are in `limitations.md`. Each value is one
/// step of the fold, and a yq-mode step that is a plain `=` of a scalar onto a field is answered
/// on the owned node (#7108); any other effect re-indexes the node it updates at every step, so
/// many values in a large node cost their product, and a fold with no binding in its step would
/// need the effect written twice.
fn with_binding_effect(source: &Expr, var: &str, effect: Expr) -> Expr {
    let bind = |source: Expr, body: Expr| Expr::As {
        expr: Box::new(source),
        var: var.to_string(),
        body: Box::new(body),
    };
    if var.starts_with(YQ_KEY_CONTEXT_PREFIX)
        || binds_one_fixed_value(source)
        || matches!(effect, Expr::Identity)
    {
        return bind(source.clone(), effect);
    }
    let boxes = Expr::pipe(vec![
        Expr::Array(Box::new(bind(
            source.clone(),
            Expr::Array(Box::new(Expr::Var(var.to_string()))),
        ))),
        Expr::Iterate,
    ]);
    let unbox = Expr::pipe(vec![Expr::Var(WITH_BINDING_BOX.to_string()), Expr::Iterate]);
    Expr::Reduce {
        input: Box::new(boxes),
        patterns: vec![Pattern::Var(WITH_BINDING_BOX.to_string())],
        init: Box::new(Expr::Identity),
        update: Box::new(bind(unbox, effect)),
    }
}

/// What yq makes of a comma in the body of `LHS |= BODY` (#6854). yq evaluates the body against
/// the target node itself, an assignment in it changes that node in place, and the update then
/// takes the first output: so `.a |= (.x = 7, .y = 1)` applies both assignments (the first
/// output is the node), where a functional evaluation keeps only the first. A comma whose first
/// branch answers the node gets the same treatment `with` gives its update
/// ([`with_update_effect`]): the writes apply in order to the evolving node, and any other branch
/// is evaluated for its errors. The comma may sit in a group, a pipe, behind a binding or ahead of
/// a `//` (`(.x = 7, .y = 1) | .z = 3`, `. as $v | .y = $v.x, .x = 9`).
///
/// `None` when nothing is rewritten, so a body without such a comma is not copied. A body whose
/// first branch is a value (`5`, `.x`, `. + 1`) keeps its first output, as yq's does; so does one
/// whose first branch may be empty (`select(..)`) while a later branch is not a write, since the
/// first output is then that later branch's value (`.a |= (select(.x == 2), 5)` is `5`).
fn update_body_effect(body: &Expr) -> Option<Expr> {
    match body {
        Expr::Paren(inner) => update_body_effect(inner).map(|inner| Expr::Paren(Box::new(inner))),
        Expr::Pipe(stages) => {
            let rewritten: Vec<Option<Expr>> = stages.iter().map(update_body_effect).collect();
            if rewritten.iter().all(Option::is_none) {
                return None;
            }
            Some(Expr::pipe(
                stages
                    .iter()
                    .zip(rewritten)
                    .map(|(stage, rewritten)| rewritten.unwrap_or_else(|| stage.clone()))
                    .collect(),
            ))
        }
        // A binding whose body answers the node writes once for each value of its source, as in
        // `with` (#7094): `.k |= (.x[] as $v | .y += $v)` adds every value, and a `select` there
        // skips a value rather than ending the update. A body that ends in a value (`.x[] as $v |
        // $v`) keeps its first output.
        Expr::As {
            expr: source,
            var,
            body: inner,
        } if !var.starts_with(YQ_KEY_CONTEXT_PREFIX)
            && !binds_one_fixed_value(source)
            && answers_the_node(inner, true) =>
        {
            Some(with_update_effect(body))
        }
        Expr::As { expr, var, body } => update_body_effect(body).map(|body| Expr::As {
            expr: expr.clone(),
            var: var.clone(),
            body: Box::new(body),
        }),
        Expr::Alternative(left, right) => {
            update_body_effect(left).map(|left| Expr::Alternative(Box::new(left), right.clone()))
        }
        Expr::Comma(items) => items
            .split_first()
            .is_some_and(|(first, rest)| {
                answers_the_node(first, false)
                    || (answers_the_node(first, true)
                        && rest.iter().all(|branch| answers_the_node(branch, false)))
            })
            .then(|| with_update_effect(body)),
        _ => None,
    }
}

/// Whether `expr` answers the node it runs on, once its in-place writes are done (the first output
/// `|=` keeps, so unlike [`is_with_write_expr`] it admits `.` and reads only a comma's first
/// branch): `.`, an
/// assignment or a delete, alone or in a group, a pipe or behind a binding. `allow_empty` also
/// admits `select`, which answers nothing when it fails.
fn answers_the_node(expr: &Expr, allow_empty: bool) -> bool {
    match expr {
        Expr::Identity => true,
        Expr::Builtin(Builtin::Select(_)) => allow_empty,
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::MetaAssign {
            slot: MetaSlot::KeyName,
            ..
        }
        | Expr::Builtin(Builtin::SetPath(..)) => true,
        Expr::Builtin(builtin) if writes_its_input(builtin) => true,
        Expr::Paren(inner) => answers_the_node(inner, allow_empty),
        Expr::Pipe(stages) => stages
            .iter()
            .all(|stage| answers_the_node(stage, allow_empty)),
        Expr::As { body, .. } => answers_the_node(body, allow_empty),
        // The first output of a comma is its first branch's.
        Expr::Comma(items) => items
            .first()
            .is_some_and(|first| answers_the_node(first, false)),
        _ => false,
    }
}

/// A stage of a `with` update whose value yq discards, kept for the one thing yq still does
/// with it: evaluate it, so an error it raises (`. + 1` on a map, `error(\"x\")`) fails the
/// `with` (#4327). `reduce STAGE as $_ (.; .)` answers the node unchanged.
fn with_discarded_stage(stage: &Expr) -> Expr {
    match stage {
        Expr::Identity => Expr::Identity,
        stage => Expr::Reduce {
            input: Box::new(stage.clone()),
            patterns: vec![Pattern::Var("_".to_string())],
            init: Box::new(Expr::Identity),
            update: Box::new(Expr::Identity),
        },
    }
}

/// `reduce select(f) as $_ (false; true)`: whether `select` passes its node on. Not
/// `(select(f) | true) // false`, where a literal answers after a stage that gave nothing, nor
/// `[select(f)] | length > 0`, which copies the node and so loses an alias's errors.
fn passes_select(select: &Expr) -> Expr {
    Expr::Reduce {
        input: Box::new(select.clone()),
        patterns: vec![Pattern::Var("_".to_string())],
        init: Box::new(Expr::Literal(Literal::Bool(false))),
        update: Box::new(Expr::Literal(Literal::Bool(true))),
    }
}

/// The `STAGE` of a [`with_discarded_stage`].
pub(crate) fn discarded_stage(expr: &Expr) -> Option<&Expr> {
    match expr {
        Expr::Reduce {
            input,
            init,
            update,
            ..
        } if matches!((&**init, &**update), (Expr::Identity, Expr::Identity)) => Some(input),
        _ => None,
    }
}

/// [`with_update_effect_in`] for the stages of a pipe. Where running them stage by stage loses an
/// error ([`stages_lose_an_error`]), the pipe is first evaluated whole for it.
fn with_update_pipe_effect(stages: &[Expr], setpath_writes: bool) -> Expr {
    let effect = with_update_stages_effect(stages, setpath_writes);
    if !stages_lose_an_error(stages) {
        return effect;
    }
    let whole = with_discarded_pipe(stages);
    if leaves_the_node_alone(&effect) {
        return whole;
    }
    Expr::pipe(vec![whole, effect])
}

/// Whether an effect built by [`with_update_stages_effect`] can only raise: it writes nothing, and
/// has no navigation that would create a key it reads.
fn leaves_the_node_alone(effect: &Expr) -> bool {
    match effect {
        Expr::Identity => true,
        Expr::If {
            then_branch,
            else_branch,
            ..
        } => leaves_the_node_alone(then_branch) && leaves_the_node_alone(else_branch),
        effect => discarded_stage(effect).is_some(),
    }
}

/// The stages of a pipe one by one: the first decides what the rest runs on.
fn with_update_stages_effect(stages: &[Expr], setpath_writes: bool) -> Expr {
    let Some((head, rest)) = stages.split_first() else {
        return Expr::Identity; // patchcov: coverage tolerate-line reason="unreachable: a parsed Pipe always has at least two stages (#4206)"
    };
    if rest.is_empty() {
        return with_update_effect_in(head, setpath_writes);
    }
    match head {
        // #9320: `.` passes its node on (`with(.a; . | .b = 2)` writes `b`).
        Expr::Identity => with_update_pipe_effect(rest, setpath_writes),
        // #9334: `select` decides, not an `if` of its condition: `.q | not` on a missing `q` gives
        // `select` nothing and an `if` a truthy value.
        Expr::Builtin(Builtin::Select(_)) => Expr::If {
            cond: Box::new(passes_select(head)),
            then_branch: Box::new(with_update_pipe_effect(rest, setpath_writes)),
            else_branch: Box::new(Expr::Identity),
        },
        // A group's own stages come first, each read as it is outside a group (#9320).
        Expr::Paren(inner) if !matches!(**inner, Expr::Comma(_)) => {
            let mut stages = match &**inner {
                Expr::Pipe(grouped) => grouped.to_vec(),
                inner => vec![inner.clone()],
            };
            stages.extend_from_slice(rest);
            with_update_pipe_effect(&stages, setpath_writes)
        }
        head if is_with_write_expr_in(head, setpath_writes) => Expr::pipe(vec![
            with_update_effect_in(head, setpath_writes),
            with_update_pipe_effect(rest, setpath_writes),
        ]),
        // A head that can name more than one node fans the rest out (#9105). Where the nodes that
        // reach a `setpath` can be counted, more than one is yq's error and one is written (#9104).
        head if is_navigation_expr(head) => {
            let one_node = is_single_static_path(head);
            let count = (setpath_writes && !one_node)
                .then(|| yq_setpath_fanned_prefix(stages).map(count_outputs))
                .flatten();
            let update = Expr::Update {
                path: Box::new(head.clone()),
                filter: Box::new(with_update_pipe_effect(
                    rest,
                    setpath_writes && (one_node || count.is_some()),
                )),
            };
            match count {
                Some(count) => Expr::pipe(vec![
                    with_discarded_stage(&yq_refuse_several_nodes(count, Expr::Identity)),
                    update,
                ]),
                None => update,
            }
        }
        _ => with_discarded_pipe(stages),
    }
}

/// The stages of a pipe whose first one makes a value: the rest run on that value, which yq discards
/// with whatever they write to it, so only an error any of them raises counts (#9331). When a later
/// stage reads a position (`5 | key`), the first alone is evaluated: the others would make the whole
/// body track one.
fn with_discarded_pipe(stages: &[Expr]) -> Expr {
    match stages {
        [head, rest @ ..] if rest.iter().any(needs_path_context) => with_discarded_stage(head),
        _ => with_discarded_stage(&Expr::pipe(stages.to_vec())),
    }
}

/// The stages whose outputs are the nodes that reach the first `setpath` of the pipe `stages`, or
/// `None` where they are one node or not known to be the nodes yq finds (#9104).
///
/// yq reads the path once over every node that reaches the stage, and a path written as a
/// collection (`["q"]`, `[]`, `[.k]`) answers once for each of them, so more than one node is its
/// error whatever the elements are. Only a prefix of keys, indexes and `.[]` that can name several
/// nodes is counted, with a comma of single paths: a `select` tests an alias differently here
/// (`select(. == 1)` over `*x`), and a false count would refuse a program yq runs.
fn yq_setpath_fanned_prefix(stages: &[Expr]) -> Option<Vec<Expr>> {
    fn steps(expr: &Expr) -> bool {
        match expr {
            Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => true,
            Expr::Paren(inner) | Expr::Optional(inner) => steps(inner),
            Expr::Comma(items) => items.iter().all(is_single_static_path),
            _ => false,
        }
    }
    let mut flat = Vec::new();
    flatten_groups(stages, &mut flat);
    let (at, path) = flat
        .iter()
        .enumerate()
        .find_map(|(at, stage)| match stage {
            Expr::Builtin(Builtin::SetPath(path, _)) => Some((at, path)),
            _ => None,
        })?;
    let prefix = &flat[..at];
    let counted = matches!(super::eval::unwrap_paren(path), Expr::Array(_))
        && prefix.iter().all(|stage| steps(stage))
        && !prefix.iter().all(|stage| is_single_static_path(stage));
    counted.then(|| prefix.iter().map(|stage| (*stage).clone()).collect())
}

/// `reduce (STAGES) as $_ (0; . + 1)`: how many outputs a pipe has.
fn count_outputs(stages: Vec<Expr>) -> Expr {
    Expr::Reduce {
        input: Box::new(Expr::pipe(stages)),
        patterns: vec![Pattern::Var("_".to_string())],
        init: Box::new(Expr::Literal(Literal::Int(0))),
        update: Box::new(Expr::arithmetic(
            ArithOp::Add,
            Expr::Identity,
            Expr::Literal(Literal::Int(1)),
        )),
    }
}

/// The number of nodes [`yq_setpath_fanned_prefix`] finds, where yq reads the prefix without
/// creating what it names, so that a key that finds nothing is no node (`.c = ((.zz, .b) |
/// setpath([]; 0))` has one). A `null` node is left out too, which can only miss an error.
fn yq_setpath_present_count(stages: &[Expr]) -> Option<Expr> {
    let mut nodes = yq_setpath_fanned_prefix(stages)?;
    nodes.push(Expr::Builtin(Builtin::Select(Box::new(Expr::compare(
        CompareOp::Ne,
        Expr::Identity,
        Expr::Literal(Literal::Null),
    )))));
    Some(count_outputs(nodes))
}

/// `if COUNT > 1 then <yq's count error> else OTHERWISE end`.
fn yq_refuse_several_nodes(count: Expr, otherwise: Expr) -> Expr {
    let literal = |text: &str| StringPart::Literal(text.to_string());
    let message = Expr::StringInterpolation(vec![
        literal("SETPATH: expected single path but found "),
        StringPart::Expr(Box::new(Expr::Identity)),
        literal(" results instead"),
    ]);
    Expr::If {
        cond: Box::new(Expr::compare(
            CompareOp::Gt,
            count.clone(),
            Expr::Literal(Literal::Int(1)),
        )),
        then_branch: Box::new(Expr::pipe(vec![
            count,
            Expr::Error(Some(Box::new(message))),
        ])),
        else_branch: Box::new(otherwise),
    }
}

/// Give the right side of a yq assignment the count error yq raises for a `setpath` that several
/// nodes reach (#9104): a pipe that fans out into it (`.c = (.a[] | setpath(["q"]; 1))`), or a
/// `map` over one node (`.c = (.a | map(setpath(["q"]; 1)))`), alone, in a group or collected.
///
/// `|=` takes the first output of a bare pipe, and one that answers nothing over an absent target
/// has a meaning of its own (`.zz |= (.[] | setpath([]; 1))` is `zz: []`) that an `if` hides, so
/// there only a `map` or a collection is counted.
#[inline(never)]
fn yq_count_setpath_nodes(value: &mut Expr, is_update: bool) {
    let count = match value {
        Expr::Paren(inner) => return yq_count_setpath_nodes(inner, is_update),
        Expr::Array(inner) => return yq_count_setpath_nodes(inner, false),
        // yq's `map` runs its body once over all the members.
        Expr::Builtin(Builtin::Map(body)) => {
            yq_setpath_present_count(&[Expr::Iterate, (**body).clone()])
        }
        Expr::Pipe(stages) => match stages.split_last() {
            Some((Expr::Builtin(Builtin::Map(body)), before))
                if before.iter().all(is_single_static_path) =>
            {
                let mut whole = before.to_vec();
                whole.extend([Expr::Iterate, (**body).clone()]);
                yq_setpath_present_count(&whole)
            }
            _ if !is_update => yq_setpath_present_count(stages),
            _ => None,
        },
        _ => None,
    };
    if let Some(count) = count {
        let written = core::mem::replace(value, Expr::Identity);
        *value = yq_refuse_several_nodes(count, written);
    }
}

/// The stages of a pipe with its groups and nested pipes spliced in, a group of a comma excepted.
fn flatten_groups<'e>(stages: &'e [Expr], out: &mut Vec<&'e Expr>) {
    for stage in stages {
        match stage {
            Expr::Paren(inner) if !matches!(**inner, Expr::Comma(_)) => {
                flatten_groups(core::slice::from_ref(&**inner), out);
            }
            Expr::Pipe(stages) => flatten_groups(stages, out),
            stage => out.push(stage),
        }
    }
}

/// Whether [`with_update_stages_effect`] may leave out an error that yq raises for the pipe `stages`:
///
/// - yq's `error` raises even after a stage that answered nothing (`.e[] | error("g")` over
///   `e: []`, `select(false) | error("g")`), where an update of no node does not run;
/// - in a group, a stage after a value that has its position read (`(key | path | error("p"))`) is
///   left out ([`with_discarded_pipe`]). Evaluated whole, the group tracks that position itself.
fn stages_lose_an_error(stages: &[Expr]) -> bool {
    let Some((head, rest)) = stages.split_first() else {
        return false; // patchcov: coverage tolerate-line reason="unreachable: a parsed Pipe always has at least two stages (#4206)"
    };
    let group = matches!(head, Expr::Paren(_));
    if !group && rest.iter().any(needs_path_context) {
        return false;
    }
    let mut flat = Vec::new();
    flatten_groups(stages, &mut flat);
    flat.iter()
        .any(|stage| matches!(stage, Expr::Error(Some(_))))
        || (group && needs_path_context(head))
}

/// Whether `expr` names one node by fixed steps (`.a`, `.a.b`, `.l[3]`, an optional `.a?`, in
/// parentheses or not): the left operands of a
/// `//` target that [`yq_alternative_target`] creates and tests.
pub(crate) fn is_single_static_path(expr: &Expr) -> bool {
    match expr {
        Expr::Field(_) | Expr::Index { .. } => true,
        Expr::Paren(inner) | Expr::Optional(inner) => is_single_static_path(inner),
        Expr::Pipe(stages) => !stages.is_empty() && stages.iter().all(is_single_static_path),
        _ => false,
    }
}

/// The operands of a `//` chain in order, `(a // b) // c` and `a // (b // c)` alike: which
/// operand a target names does not depend on the grouping.
fn alternative_operands<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::Paren(inner) => alternative_operands(inner, out),
        Expr::Alternative(left, right) => {
            alternative_operands(left, out);
            alternative_operands(right, out);
        }
        operand => out.push(operand),
    }
}

/// yq's update-or-create idiom (#7068): an update whose target is a `//` chain of operands that
/// each name one node by fixed steps (`.a`, `.a.b`, `.l[3]`), ending in an operand that writes
/// (`(.a // (.a = 0)) += 1`). The answer is the writes to make first and the target to update
/// after them, so the update's own value is written once; `None` for any other target.
///
/// yq evaluates the target in the document the update writes to: reading `L` creates it as `null`
/// when it is absent, `L`'s node is the target when it is truthy, and otherwise the next operand
/// is evaluated in that same document, so the write changes `L`'s node, which `//` then tests
/// again: the target is `L`'s node if it is truthy now, and the document otherwise (an
/// assignment's value). So the idiom creates `a: 1`, and `(.a // (.c.d = 0)) += 1` adds `1` to
/// the document, an error. Measured against yq v4.53.3.
///
/// The writes are, for each `L` in turn, `(L |= .) | ([L] | .[0] | not | not) as $t |
/// select($t | not) |= NEXT`, ending in the last operand's writes: `L |= .` creates `L`, the next
/// operand runs only while every `L` before it is falsy (`[L] | .[0]` reads an `L` that yields
/// nothing, `.a.b` through a scalar `a`, as `null`), and the conditional writes are
/// `with(select(..); ..)`, which keep comments and style where an `if` would not. The target is
/// `if L0 then L0 elif L1 then L1 ... else . end`. A chain that ends in anything else (`(.a // .z)
/// = 1`) keeps the path resolver's reading, which does not create `a`: see `limitations.md`.
fn yq_alternative_target(target: &Expr) -> Option<(Expr, Expr)> {
    let mut operands = Vec::new();
    alternative_operands(target, &mut operands);
    let lefts = operands
        .iter()
        .take(operands.len() - 1)
        .take_while(|operand| is_single_static_path(operand))
        .count();
    if lefts == 0 || !is_with_write_expr(operands[lefts]) {
        return None;
    }
    // `[L] | .[0]`: an `L` that yields nothing is falsy, as `null` is.
    let first = |left: &Expr| Expr::pipe(vec![Expr::Array(Box::new(left.clone())), Expr::index(0)]);
    let writes = operands[..lefts].iter().enumerate().rev().fold(
        with_update_effect(operands[lefts]),
        |next, (depth, left)| {
            // The variable's name cannot be written in a filter.
            let var = format!("// left {depth}");
            Expr::pipe(vec![
                Expr::Update {
                    path: Box::new((*left).clone()),
                    filter: Box::new(Expr::Identity),
                },
                Expr::As {
                    expr: Box::new(Expr::pipe(vec![first(left), Expr::Not, Expr::Not])),
                    var: var.clone(),
                    body: Box::new(Expr::Update {
                        path: Box::new(Expr::Builtin(Builtin::Select(Box::new(Expr::pipe(vec![
                            Expr::Var(var),
                            Expr::Not,
                        ]))))),
                        filter: Box::new(next),
                    }),
                },
            ])
        },
    );
    // The document is the target once every left operand is falsy, unless the write left it falsy
    // too, when the operands after the write decide (`. // REST`).
    let after_write = operands[lefts + 1..]
        .iter()
        .rev()
        .map(|operand| (*operand).clone())
        .reduce(|rest, operand| Expr::alternative(operand, rest))
        .map_or(Expr::Identity, |rest| {
            Expr::alternative(Expr::Identity, rest)
        });
    let target = operands[..lefts]
        .iter()
        .rev()
        .fold(after_write, |otherwise, left| Expr::If {
            cond: Box::new(first(left)),
            then_branch: Box::new((*left).clone()),
            else_branch: Box::new(otherwise),
        });
    Some((writes, target))
}

/// yq's operators that write to the nodes they are given without an `=` in their text, or that run
/// text the parser does not see (`eval`), lowercase and without `_` (yq spells `sort_keys` as
/// `sortKeys` too). From running each of yq v4.53.3's operators in `with(X; . | OP)`; `ireduce`
/// writes to an accumulator that is a node of the document.
const YQ_WRITING_WORDS: &[&str] = &[
    "with",
    "del",
    "delpaths",
    "setpath",
    "sortkeys",
    "explode",
    "flatten",
    "mapvalues",
    "ireduce",
    "eval",
];

/// Whether the yq expression `text` can write to a node: it holds an assignment, each of which is
/// spelled with an `=`, or one of [`YQ_WRITING_WORDS`]. It scans the text lexically (skipping
/// comments, double-quoted string literals outside `\(... )` interpolations, `.field` names, and
/// `$var` names) rather than the tree, so no desugaring can hide a write while benign strings,
/// comments, field names, and variable names are not misclassified (#9176).
#[cold]
#[inline(never)]
fn yq_text_may_write(text: &str) -> bool {
    let bytes = text.as_bytes();
    let (mut i, mut in_string, mut interp_parens) = (0, false, Vec::<u32>::new());
    while i < bytes.len() {
        if in_string {
            match bytes[i] {
                b'\\' if bytes.get(i + 1) == Some(&b'(') => {
                    interp_parens.push(0);
                    in_string = false;
                    i += 2;
                }
                b'\\' => i += 2,
                b'"' => {
                    in_string = false;
                    i += 1;
                }
                _ => i += 1,
            }
            continue;
        }
        match bytes[i] {
            b'#' => {
                i += bytes[i..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(bytes.len() - i, |n| n + 1);
            }
            b'"' => {
                in_string = true;
                i += 1;
            }
            b'(' => {
                if let Some(depth) = interp_parens.last_mut() {
                    *depth += 1;
                }
                i += 1;
            }
            b')' => {
                if let Some(depth) = interp_parens.last_mut() {
                    if *depth == 0 {
                        interp_parens.pop();
                        in_string = true;
                    } else {
                        *depth -= 1;
                    }
                }
                i += 1;
            }
            b'=' if bytes.get(i + 1) == Some(&b'=') => i += 2,
            b'=' => {
                // `.a<=3` assigns to the key `a<`: `<=` is a comparison where something ended the name.
                let compares = matches!(
                    bytes[..i],
                    [.., b'!'] | [.., b' ' | b'\n' | b')' | b']', b'<' | b'>']
                );
                if !compares {
                    return true;
                }
                i += 1;
            }
            b'.' if bytes.get(i + 1) == Some(&b'.') => i += 2,
            b'.' | b'$' => {
                i += 1;
                while bytes
                    .get(i)
                    .is_some_and(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                {
                    i += 1;
                }
            }
            b if b.is_ascii_alphanumeric() || b == b'_' => {
                let start = i;
                while bytes
                    .get(i)
                    .is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    i += 1;
                }
                if YQ_WRITING_WORDS.iter().any(|writer| {
                    bytes[start..i]
                        .iter()
                        .copied()
                        .filter(|&b| b != b'_')
                        .map(|b| b.to_ascii_lowercase())
                        .eq(writer.bytes())
                }) {
                    return true;
                }
            }
            _ => i += 1,
        }
    }
    false
}

/// Whether a binary chain built by [`Parser::parse_yq_min_max_chain`] has no assignment link
/// (`*=`) and no bare `min`/`max`/`first` operand that yq's precedence rejects (`min().b + min`,
/// #9176).
fn is_yq_min_max_chain_ok(expr: &Expr) -> bool {
    match expr {
        Expr::Arithmetic { left, right, .. }
        | Expr::Compare { left, right, .. }
        | Expr::Alternative(left, right) => {
            is_yq_min_max_chain_ok(left) && is_yq_min_max_chain_ok(right)
        }
        Expr::Builtin(Builtin::Min | Builtin::Max | Builtin::First)
        | Expr::Update { .. }
        | Expr::Assign { .. }
        | Expr::CompoundAssign { .. } => false,
        _ => true,
    }
}

/// Whether `expr` only walks to nodes of the document (`.b`, `.[0]`, `.[]`, `.a.b`, `.a?`).
fn is_navigation_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => true,
        Expr::Paren(inner) | Expr::Optional(inner) => is_navigation_expr(inner),
        Expr::Comma(items) => !items.is_empty() && items.iter().all(is_navigation_expr),
        Expr::Pipe(stages) => !stages.is_empty() && stages.iter().all(is_navigation_expr),
        _ => false,
    }
}

/// Whether `expr` is an in-place write of a `with` update: an assignment (`=`, `|=`, `op=`, `//=`),
/// a builtin that writes its input ([`writes_its_input`]) or a `setpath` (#9105), alone or comma'd
/// or piped with others, or behind a binding (#7068). It reads every branch of a comma, where
/// [`answers_the_node`] reads the first. Not `eval::is_assignment_expr`, whose answer serves the
/// evaluator's own analyses and so has to stay what they need.
fn is_with_write_expr(expr: &Expr) -> bool {
    is_with_write_expr_in(expr, true)
}

/// [`is_with_write_expr`], with a `setpath` counted as a write only where `setpath_writes`
/// ([`with_update_effect_in`], #9105).
fn is_with_write_expr_in(expr: &Expr, setpath_writes: bool) -> bool {
    let is_write = |expr: &Expr| is_with_write_expr_in(expr, setpath_writes);
    match expr {
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::MetaAssign {
            slot: MetaSlot::KeyName,
            ..
        } => true,
        // These write in place like an assignment (see `with_update_effect`).
        Expr::Builtin(Builtin::SetPath(..)) => setpath_writes,
        Expr::Builtin(builtin) => writes_its_input(builtin),
        Expr::Paren(inner) => is_write(inner),
        // A binding around writes writes in place (`(.x as $v | .y = $v) | .z = 2` writes `y`
        // and `z`, as yq does; #7068's rewritten `//` updates are such bindings).
        Expr::As { body, .. } => is_write(body),
        Expr::Comma(items) => !items.is_empty() && items.iter().all(is_write),
        Expr::Pipe(stages) => !stages.is_empty() && stages.iter().all(is_write),
        _ => false,
    }
}

/// The prefix of the variable a shorthand object key's output is bound to (#5323). It starts
/// with `%`, which no jq variable name can, so it never meets a program's own.
const SHORTHAND_KEY_VAR: &str = "%shorthand key";

/// `body` with `var` bound to each output of `source`.
fn bind_var(source: Expr, var: String, body: Expr) -> Expr {
    Expr::As {
        expr: Box::new(source),
        var,
        body: Box::new(body),
    }
}

/// An object construction whose interpolated shorthand keys (`{"a\(1,2)"}`) may yield several
/// values (#5323). jq evaluates the key once and indexes with that output, so each key output
/// pairs with its own value, and the entries nest first-outermost. `entries` holds each such
/// entry as `{($v): .[$v]}` over the variable `marks` names (`(index, variable, key string)`,
/// in entry order), and the object is rebuilt so that variable is bound where jq binds it:
///
/// ```text
/// {E1, "a\(K)", E3}  ==>  {E1} as $o | (K as $v | {($v): .[$v], E3}) as $r | $o + $r
/// ```
///
/// The entries before a key are a loop of their own and run first; `$o + $r` inserts the later
/// entries after them, as the object construction would.
fn lower_multi_valued_shorthand_keys(
    mut entries: Vec<ObjectEntry>,
    marks: Vec<(usize, String, Expr)>,
) -> Expr {
    let mut later: Option<Expr> = None;
    let mut first_index = entries.len();
    for (index, var, key_string) in marks.into_iter().rev() {
        let segment = Expr::Object(entries.split_off(index));
        let body = match later.take() {
            None => segment,
            Some(rest) => {
                let (head_var, rest_var) = (format!("{var} head"), format!("{var} rest"));
                let both = Expr::arithmetic(
                    ArithOp::Add,
                    Expr::Var(head_var.clone()),
                    Expr::Var(rest_var.clone()),
                );
                bind_var(segment, head_var, bind_var(rest, rest_var, both))
            }
        };
        later = Some(bind_var(key_string, var, body));
        first_index = index;
    }
    let lowered = later.expect("at least one multi-valued key");
    let lowered = if first_index == 0 {
        lowered
    } else {
        let (head_var, rest_var) = (
            format!("{SHORTHAND_KEY_VAR} head {first_index}"),
            format!("{SHORTHAND_KEY_VAR} rest {first_index}"),
        );
        let both = Expr::arithmetic(
            ArithOp::Add,
            Expr::Var(head_var.clone()),
            Expr::Var(rest_var.clone()),
        );
        bind_var(
            Expr::Object(entries),
            head_var,
            bind_var(lowered, rest_var, both),
        )
    };
    Expr::Paren(Box::new(lowered))
}

/// Whether `expr` yields exactly one value on every input -- a conservative syntactic check,
/// `false` for anything it cannot see through (a call, a generator, an iteration). A string
/// interpolation is one when every `\(E)` is (#5298).
fn is_surely_single_valued(expr: &Expr) -> bool {
    match expr {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Literal(_)
        | Expr::Var(_)
        | Expr::TrackedVar(_)
        | Expr::Format(_)
        | Expr::Not
        // An array collects whatever its body yields into one value.
        | Expr::Array(_) => true,
        // One value, or a raised error: the shorthand is `.[K]` either way.
        Expr::Slice { .. } => true,
        Expr::Paren(inner) | Expr::Negate(inner) => is_surely_single_valued(inner),
        Expr::Alternative(left, right) | Expr::And(left, right) | Expr::Or(left, right) => {
            is_surely_single_valued(left) && is_surely_single_valued(right)
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            is_surely_single_valued(cond)
                && is_surely_single_valued(then_branch)
                && is_surely_single_valued(else_branch)
        }
        Expr::Pipe(stages) => stages.iter().all(is_surely_single_valued),
        Expr::Arithmetic { left, right, .. } | Expr::Compare { left, right, .. } => {
            is_surely_single_valued(left) && is_surely_single_valued(right)
        }
        Expr::StringInterpolation(parts) => parts.iter().all(|part| match part {
            StringPart::Literal(_) => true,
            StringPart::Expr(inner) => is_surely_single_valued(inner),
        }),
        Expr::Builtin(
            Builtin::ToString
            | Builtin::Length
            | Builtin::Type
            | Builtin::AsciiDowncase
            | Builtin::AsciiUpcase
            | Builtin::Downcase
            | Builtin::Upcase
            | Builtin::Floor
            | Builtin::Ceil
            | Builtin::Round,
        ) => true,
        _ => false,
    }
}

/// jq's constant folding for module metadata (#5344): the value of `expr` when it is built
/// only from literals, or `None` when jq would call it `Module metadata must be constant`.
///
/// What folds, captured live against jq 1.7.1: a `null`/`true`/`false`/number/string literal
/// without interpolation (a number keeps its spelling, `1.50` and `0.1e2` print as written
/// and as `1E+1`), parentheses, an array of constants, an object whose keys are constant
/// strings (an identifier, a keyword, a quoted string or a parenthesised constant string)
/// and whose values are constant, and an arithmetic or comparison operator over two
/// constants that does not fail (`(1+2)`, `("x"*2)`, `({a:1}+{b:2})`, `(null+1)`). A
/// repeated key keeps its first position and takes the last value. Not constant: unary
/// minus (`-1`), `and`/`or`/`//`, a pipe, a comma outside an array, a path, a variable, a
/// call, an interpolated string, and an operator that fails (`1+"x"`, `1/0`).
fn fold_constant(expr: &Expr) -> Option<OwnedValue> {
    match expr {
        Expr::Literal(literal) => Some(OwnedValue::from(literal)),
        Expr::Paren(inner) => fold_constant(inner),
        Expr::Array(inner) => {
            // `[]` is an array of an empty comma; a lone item has no comma at all.
            let items = match &**inner {
                Expr::Comma(items) => items.iter().map(fold_constant).collect::<Option<_>>()?,
                single => vec![fold_constant(single)?],
            };
            Some(OwnedValue::array_from(items))
        }
        Expr::Object(entries) => {
            let mut pairs: Vec<(String, OwnedValue)> = Vec::new();
            for entry in entries {
                let key = match &entry.key {
                    ObjectKey::Literal(key) => key.clone(),
                    ObjectKey::Expr(key) => fold_constant(key)?.as_str()?.to_string(),
                    ObjectKey::Bare => return None,
                };
                let value = fold_constant(&entry.value)?;
                match pairs.iter_mut().find(|(seen, _)| *seen == key) {
                    Some(pair) => pair.1 = value,
                    None => pairs.push((key, value)),
                }
            }
            Some(OwnedValue::object_from(pairs))
        }
        Expr::Arithmetic {
            op, left, right, ..
        } => arith_combine::<JqSemantics>(*op, fold_constant(left)?, fold_constant(right)?).ok(),
        Expr::Compare { op, left, right } => Some(OwnedValue::Bool(
            apply_compare_op::<JqSemantics>(*op, &fold_constant(left)?, &fold_constant(right)?),
        )),
        _ => None,
    }
}

/// Whether `text` holds a unary minus outside a string or a comment: a `-` at the start of
/// an operand, which is to say after nothing or after an opening bracket, a comma, a colon or
/// an operator. A `-` after an operand is a subtraction, which jq does fold.
fn has_unary_minus(text: &str) -> bool {
    let mut previous: Option<char> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                while let Some(inner) = chars.next() {
                    match inner {
                        '\\' => {
                            chars.next();
                        }
                        '"' => break,
                        _ => {}
                    }
                }
                previous = Some('"');
            }
            '#' => {
                for inner in chars.by_ref() {
                    if inner == '\n' {
                        break;
                    }
                }
            }
            c if is_program_whitespace(c) => {}
            '-' => {
                if previous.is_none_or(|p| "([{,:;|=!<>+-*/%".contains(p)) {
                    return true;
                }
                previous = Some('-');
            }
            c => previous = Some(c),
        }
    }
    false
}

/// [`fold_constant`]'s result as the metadata value the AST keeps.
fn meta_from_owned(value: &OwnedValue) -> MetaValue {
    match value {
        OwnedValue::Null => MetaValue::Null,
        OwnedValue::Bool(b) => MetaValue::Bool(*b),
        OwnedValue::SpelledScalar(kind, _) => meta_from_owned(&kind.canonical()),
        OwnedValue::Int(n) => MetaValue::Number(Literal::Int(*n)),
        OwnedValue::Float(f) => MetaValue::Number(Literal::Float(*f)),
        OwnedValue::NumberLiteral(repr, text) => {
            MetaValue::Number(Literal::NumberLiteral(*repr, text.to_string()))
        }
        OwnedValue::String(s) => MetaValue::String(s.as_str().to_string()),
        OwnedValue::Array(items) => MetaValue::Array(items.iter().map(meta_from_owned).collect()),
        OwnedValue::Object(fields) => MetaValue::Object(
            fields
                .iter()
                .map(|(key, value)| (key.to_owned(), meta_from_owned(value)))
                .collect(),
        ),
    }
}

/// The one definition of what `$name` (the `$` already consumed) desugars
/// to: jq's two pseudo-variables, `$__loc__`/`$ENV`, get their own
/// dedicated node; every other name is an ordinary bound-variable
/// reference. `line` is the 1-based source line the `$` itself started on
/// (only `$__loc__` uses it, for its own `{file, line}` payload). Shared
/// by the primary `$var` expression dispatch and the `{$a}`/`{$a: ...}`
/// object-construction forms (#2724) so the two can't independently drift
/// on which names get pseudo-variable treatment -- the exact "duplicated
/// predicates diverge silently" shape #2728 found for identifier-start
/// rules, per CLAUDE.md's #106 note.
///
/// `jq_pseudo` is false in `succinctly yq` without `--jq-extensions` (#7616, #7997): yq has neither
/// `$ENV` nor `$__loc__`, so there each is an ordinary variable, unbound unless the program binds it,
/// and reads as nothing, as `$foo` does (`yq -n '[$ENV] | length'` is `0`, and `1 as $__loc__ |
/// $__loc__` is `1`). See [`Parser::jq_pseudo_vars`].
fn dollar_var_expr(name: String, line: usize, jq_pseudo: bool) -> Expr {
    if name == "__loc__" && jq_pseudo {
        // #2774: the parser has no notion of which file it is reading (a
        // module's text arrives here identically to the main filter's), so
        // `file` always starts `None` -- `ModuleLoader` stamps it in after
        // the fact for a def sourced from an `include`d module or `~/.jq`.
        Expr::Loc { line, file: None }
    } else if name == "ENV" && jq_pseudo {
        Expr::Env
    } else {
        Expr::Var(name)
    }
}

/// The variable `_nwise(n)`'s expansion binds its argument to first (#6684): a name a program
/// cannot spell, so [`nwise_fallback_arity`] and its siblings recognize the shape.
const NWISE_ONE_VAR: &str = "__nwise_1";
/// The same marker for the expansion of `_nwise(a; n)`: `n`'s generator is bound to it.
const NWISE_TWO_VAR: &str = "__nwise_m";

/// jq 1.7.1's `_nwise` (#6684), as its builtin.jq defines it:
///
/// ```jq
/// def _nwise($n): def n: if length <= $n then . else .[0:$n] , (.[$n:] | n) end; n;
/// def _nwise(a; $n): a | _nwise($n);
/// ```
///
/// (Both captured against the pinned jq, not taken from its manual: the manual does not document
/// it, and the second form was not what the first draft of this guessed.) Expanded at the call
/// site, with the argument expressions bound where jq binds `$n` and put where `a` is called, so
/// `[_nwise(2,3)]` chunks by 2 and then by 3, `_nwise(a; 3)` chunks each output of `a`, and a
/// `$n` generator is the outer loop. The extra names, `$__nwise_1` and `$__nwise_m`, are not ones
/// a program writes (as jq's own `$__loc__`), and the arguments are parsed outside the template,
/// so they cannot see its variables. The template is parsed by a parser of its own, which has no
/// program `def`s, so its `length` and its slices are the builtins whatever the program defines.
fn nwise_expansion(mut args: Vec<Expr>) -> Expr {
    // `n` and `$n` are jq's own names. An argument expression sits outside the scope of both
    // (`a` of the two-argument form is evaluated under `$__nwise_m` alone).
    const BODY: &str = "def n: if length <= $n then . else .[0:$n] , (.[$n:] | n) end; n";
    // The template binds `$n` with `as`, whose body the parser refuses at the native-stack floor
    // (#7475); a program parsed close to the floor reaches this from inside its own parse, so the
    // template is parsed with the floor lifted, as a fixed, shallow text (#7676).
    let template = |source: String| {
        super::eval::with_native_stack_floor_lifted(|| parse_with_mode(&source, ParserMode::Jq))
            .expect("jq's _nwise template parses")
    };
    if args.len() == 1 {
        Expr::As {
            expr: Box::new(args.remove(0)),
            var: NWISE_ONE_VAR.to_string(),
            body: Box::new(template(format!("${NWISE_ONE_VAR} as $n | {BODY}"))),
        }
    } else {
        // `_nwise(a; $n)`: `$n`'s generator is the outer loop, `a` is evaluated inside it.
        let a = args.remove(0);
        Expr::As {
            expr: Box::new(args.remove(0)),
            var: NWISE_TWO_VAR.to_string(),
            body: Box::new(Expr::Pipe(
                vec![
                    a,
                    Expr::Paren(Box::new(template(format!(
                        "${NWISE_TWO_VAR} as $n | {BODY}"
                    )))),
                ]
                .into(),
            )),
        }
    }
}

/// The arity of a stored `_nwise` expansion (#6684), for `resolve.rs`'s shadowing check: the call
/// is a `builtin_fallback`, so a `def _nwise` of the same arity in scope wins and any other
/// (another arity, a def in a scope the call is outside of, a `def` spelled in a comment) leaves
/// jq's builtin. `None` for any other expression.
pub(crate) fn nwise_fallback_arity(expr: &Expr) -> Option<usize> {
    match expr {
        Expr::As { var, .. } if var == NWISE_ONE_VAR => Some(1),
        Expr::As { var, .. } if var == NWISE_TWO_VAR => Some(2),
        _ => None,
    }
}

/// The call's own arguments out of a stored `_nwise` expansion, in the order written (`a`, then
/// `n`), moved out; `Err` hands any other expression back.
pub(crate) fn nwise_fallback_into_args(expr: Expr) -> Result<Vec<Expr>, Expr> {
    match expr {
        Expr::As { var, expr, .. } if var == NWISE_ONE_VAR => Ok(alloc::vec![*expr]),
        Expr::As { var, expr, body } if var == NWISE_TWO_VAR => {
            let a = if let Expr::Pipe(stages) = *body {
                stages.into_iter().next()
            } else {
                None
            };
            Ok(a.into_iter().chain(Some(*expr)).collect())
        }
        other => Err(other),
    }
}

/// [`nwise_fallback_into_args`], by reference.
pub(crate) fn nwise_fallback_children(expr: &Expr) -> Option<Vec<&Expr>> {
    let Expr::As { var, expr, body } = expr else {
        return None;
    };
    let a = if let Expr::Pipe(stages) = body.as_ref() {
        stages.first()
    } else {
        None
    };
    match var.as_str() {
        NWISE_ONE_VAR => Some(alloc::vec![expr.as_ref()]),
        NWISE_TWO_VAR => Some(a.into_iter().chain(Some(expr.as_ref())).collect()),
        _ => None,
    }
}

/// #7739: the names jq's parser compiles an operator or a syntactic form into a
/// call to (`gen_binop`, `gen_format`, `gen_update`, `gen_definedor_assign` in
/// jq 1.7.1's and 1.8.2's `parser.y`): every binary arithmetic and comparison
/// operator that is not constant-folded, unary minus (`_negate`), `@name` and
/// string interpolation (`format/1`, and `_plus/2` for the concatenation), `..`
/// (`recurse/0`), `|=` and the update-assignments (`_modify/2`) and `=`
/// (`_assign/2`). The call is resolved by ordinary lexical scope, so a `def` of
/// the name and arity in scope replaces the operator. `error/0` (`break`) has its
/// own path (#2687).
pub(crate) const OPERATOR_CALL_NAMES: [&str; 16] = [
    "_plus",
    "_minus",
    "_multiply",
    "_divide",
    "_mod",
    "_equal",
    "_notequal",
    "_less",
    "_greater",
    "_lesseq",
    "_greatereq",
    "_negate",
    "format",
    "recurse",
    "_modify",
    "_assign",
];

/// The variable an update-assignment's right side is bound to (#7739), as jq's
/// `gen_update` binds it to a fresh `$tmp`: a name no program can spell.
pub(crate) const UPDATE_TMP_VAR: &str = "*update-tmp";

/// The call jq compiles a binary arithmetic operator into (#7739).
fn arith_call_name(op: &ArithOp) -> &'static str {
    match op {
        ArithOp::Add => "_plus",
        ArithOp::Sub => "_minus",
        ArithOp::Mul(_) => "_multiply",
        ArithOp::Div => "_divide",
        ArithOp::Mod => "_mod",
    }
}

/// The binary operator an update-assignment applies (#7739).
fn assign_arith_op(op: &AssignOp) -> ArithOp {
    match op {
        AssignOp::Add => ArithOp::Add,
        AssignOp::Sub => ArithOp::Sub,
        AssignOp::Mul(flags) => ArithOp::Mul(*flags),
        AssignOp::Div => ArithOp::Div,
        AssignOp::Mod => ArithOp::Mod,
    }
}

/// The call jq compiles a comparison operator into (#7739).
fn compare_call_name(op: &CompareOp) -> &'static str {
    match op {
        CompareOp::Eq => "_equal",
        CompareOp::Ne => "_notequal",
        CompareOp::Lt => "_less",
        CompareOp::Le => "_lesseq",
        CompareOp::Gt => "_greater",
        CompareOp::Ge => "_greatereq",
    }
}

/// The argument jq's `gen_format` hands `format/1` for an `@name` (#7739):
/// the name after the `@`. `None` for a format jq has no `@name` for.
pub(crate) fn format_call_argument(format: &FormatType) -> Option<String> {
    Some(
        match format {
            FormatType::Text => "text",
            FormatType::Json => "json",
            FormatType::Uri => "uri",
            FormatType::Csv => "csv",
            FormatType::Tsv => "tsv",
            FormatType::Base64 => "base64",
            FormatType::Base64d => "base64d",
            FormatType::Html => "html",
            FormatType::Sh => "sh",
            FormatType::Urid => "urid",
            FormatType::Yaml => "yaml",
            FormatType::Props => "props",
            FormatType::Unknown(name) => name.as_str(),
            _ => return None,
        }
        .to_string(),
    )
}

/// Whether jq's `constant_fold` folds `expr` as an operand (#7739): a single
/// constant -- a literal (a negative number is `_negate` of one, so not), `$__loc__`,
/// or an array or object built of constants. Two such operands fold at
/// compile time, so no call is made and no `def` replaces the operator.
fn is_fold_constant(expr: &Expr) -> bool {
    match expr {
        Expr::Literal(Literal::NumberLiteral(_, text)) => !text.starts_with('-'),
        Expr::Literal(Literal::Int(i)) => *i >= 0,
        Expr::Literal(Literal::Float(f)) => !f.is_sign_negative(),
        Expr::Literal(_) | Expr::Loc { .. } => true,
        Expr::Paren(inner) => is_fold_constant(inner),
        Expr::Array(inner) => match &**inner {
            Expr::Comma(items) => items.iter().all(is_fold_constant),
            item => is_fold_constant(item),
        },
        Expr::Object(entries) => entries.iter().all(|entry| {
            matches!(entry.key, ObjectKey::Literal(_)) && is_fold_constant(&entry.value)
        }),
        _ => false,
    }
}

/// #2036 Direction 3: a cheap, deliberately over-approximate scan for every
/// identifier spelled after a `def` keyword anywhere in `input`, plus (#2723)
/// every identifier spelled in that `def`'s own parameter list -- see
/// `Parser::shadowable_defs`'s own doc comment for why imprecision here is
/// safe (a false positive costs one wasted double-parse at one call site; a
/// false negative is impossible to turn into a wrong *answer* either, since
/// `resolve.rs`'s own scope-aware pass is what actually decides shadowing,
/// this is only a hint for which call sites are worth asking it about).
/// Deliberately not lexically aware -- does not skip string literals or
/// comments, so `"def foo"` or `# def foo` also add `foo` to the set. Plain
/// substring scanning, not a real lexer pass, by design.
fn collect_def_names(input: &str) -> BTreeSet<String> {
    // Yq mode's own `-`-in-identifier extension (`.my-key`) is folded in
    // unconditionally here too, even though real `def` doesn't exist in yq
    // at all without succinctly's own extension -- a mode-blind superset
    // only ever widens the (already-imprecise) set, never narrows it.
    fn is_ident_continue(c: char) -> bool {
        is_ident_continue_char(c) || c == '-'
    }

    // #2036 review round 2's comment-skip loop, factored out so the
    // parameter-list scan below (#2723) can reuse it verbatim instead of
    // hand-duplicating it -- real jq's own `skip_ws` skips both whitespace
    // and comments, repeatedly, wherever it appears in a `def` header.
    fn skip_ws_and_comments(mut rest: &str) -> &str {
        loop {
            let trimmed = rest.trim_start_matches(is_program_whitespace);
            let Some(after_hash) = trimmed.strip_prefix('#') else {
                return trimmed;
            };
            rest = match after_hash.find('\n') {
                Some(i) => &after_hash[i..],
                None => "",
            };
        }
    }

    // Scans one identifier off the front of `s` (whitespace/comments
    // already skipped by the caller), returning it and everything after
    // it. Shared by the def-name extraction and the parameter-list walk
    // below (#2805 review) rather than hand-duplicated between them, per
    // this codebase's own "duplicated predicates diverge silently" lesson
    // (#106, #2728) that `is_ident_start_char`'s own doc comment cites.
    fn scan_leading_ident(s: &str) -> Option<(&str, &str)> {
        let mut chars = s.char_indices();
        let (_, first) = chars.next()?;
        if !is_ident_start_char(first) {
            return None;
        }
        let mut end = chars
            .find(|&(_, c)| !is_ident_continue(c))
            .map_or(s.len(), |(i, _)| i);
        // #5590: jq lexes `a::b` as one name, so `def a::b` defines `a::b` and shadows no `a`.
        while let Some(part) = s[end..].strip_prefix("::") {
            let Some(c) = part.chars().next().filter(|&c| is_ident_start_char(c)) else {
                break;
            };
            end += 2 + c.len_utf8();
            end += s[end..]
                .find(|c: char| !is_ident_continue(c))
                .unwrap_or(s.len() - end);
        }
        Some((&s[..end], &s[end..]))
    }

    let mut names = BTreeSet::new();
    for (start, _) in input.match_indices("def") {
        let end = start + 3;
        let before_ok = input[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_ident_continue(c) && !is_ident_start_char(c));
        let after_ok = input[end..]
            .chars()
            .next()
            .is_none_or(|c| !is_ident_continue(c));
        if !before_ok || !after_ok {
            continue;
        }
        // #2036 review round 2: `trim_start()` alone only skips whitespace,
        // not a `#`-comment between `def` and its name -- real jq's own
        // `skip_ws` (which this prescan is meant to approximate) skips both,
        // repeatedly, so a comment here must be skipped too or a `def`
        // separated from its name by one is invisible to this scan and the
        // shadow it should have enabled silently never fires. Confirmed
        // live: `def #c\nlength: 99; length` returned `0` (the real
        // builtin) instead of `99` before this fix.
        let rest = skip_ws_and_comments(&input[end..]);
        let Some((name, after_name_start)) = scan_leading_ident(rest) else {
            continue;
        };
        names.insert(name.to_string());

        // #2723: a def's *parameters* can shadow a zero-arity (or
        // wrong-arity-shadowable) builtin inside the def's own body
        // exactly the way the def's own name can -- confirmed live against
        // jq 1.7.1, `def f(length): length; f(1)` answers `1`, not the
        // real `length` builtin's `0`. `resolve.rs::check`'s `FuncDef` arm
        // already pushes every parameter into scope at arity 0, identically
        // to the def's own name, so once a bare `length` reference reaches
        // it as a shadow candidate it resolves correctly -- the only gap
        // was here: this prescan used to collect only the def's own name,
        // so the parser committed a parameter-shadowed builtin straight to
        // `Expr::Builtin(Length)` with no shadow-candidate wrapping at all,
        // and `resolve.rs`'s scope-aware check never got a chance to see
        // it. `$`-style parameters are stripped of their leading `$` before
        // being recorded, since they bind a *variable* (`$name`), but a
        // `$`-style parameter *also* binds the bare namespace to the same
        // argument per jq's own `def f($x): body` == `def f(x): x as $x |
        // body` desugaring, so the bare spelling still needs to be in this
        // set to shadow the builtin (confirmed live: `[1,2,3] | def
        // f($length): length; f(1)` is `1` in jq, not `3`).
        //
        // #2805 review: a plain `find(')')`/`split(';')` over the raw
        // remaining text -- this function's first cut at this scan -- is
        // fooled by a `#`-comment inside the parameter list containing
        // either character, silently reopening the exact bug this issue
        // fixes for a comment-containing header (confirmed live: `def
        // f(#c)\nlength): length; f(1)` mistook the comment's own `)` for
        // the list's close and left `length` out of `names` entirely,
        // still answering `0`), and the unbounded forward `find(')')` scan
        // is O(n) *per `def` occurrence* even when the paren is never
        // closed, making a file with many such occurrences O(n^2) overall
        // (confirmed live: doubling a crafted `"def a(".repeat(n)` input
        // roughly quadrupled prescan time). Walking the list one token at
        // a time instead -- skipping whitespace/comments before every
        // token via `skip_ws_and_comments`, the same helper the def name
        // above already uses -- fixes both: a comment's `)`/`;` is
        // invisible to this walk because the whole comment is skipped
        // before the walk inspects what follows it, and the walk bails
        // (keeping whatever it already collected) the moment a token isn't
        // `IDENT` followed by `;`/`,`/`)`, so an unclosed list costs at
        // most its own length, never a scan of everything after it. Only `;`
        // separates parameters, as in `Parser::parse_func_params` and real jq
        // (a comma-separated parameter list is a syntax error, #7457).
        let after_name = skip_ws_and_comments(after_name_start);
        if let Some(mut rest_params) = after_name.strip_prefix('(') {
            loop {
                rest_params = skip_ws_and_comments(rest_params);
                let unprefixed = rest_params.strip_prefix('$').unwrap_or(rest_params);
                let Some((pname, after_pname)) = scan_leading_ident(unprefixed) else {
                    break;
                };
                names.insert(pname.to_string());
                rest_params = skip_ws_and_comments(after_pname);
                match rest_params.chars().next() {
                    Some(';') => rest_params = &rest_params[1..],
                    _ => break,
                }
            }
        }
    }
    names
}

/// Round `idx` down to the nearest `char` boundary of `s`, never going below
/// `floor` -- shared by [`Parser::peek_str`] below and `error.rs`'s
/// `PreviewSink::truncate_to`/`write_str` (#2984), which had each hand-rolled
/// this identical loop independently (`peek_str`'s own #2975 doc comment has
/// the "why floor, not ceil" reasoning; not repeated at the other two
/// call sites, which is exactly the drift risk this collapses). No stable
/// `core`/`std` equivalent exists at this crate's MSRV (1.89.0) --
/// `str::floor_char_boundary` is stable only since 1.91.
///
/// `floor` must itself already be a `char` boundary of `s` (code review on
/// #2984: the loop only stops descending once `idx == floor`, without ever
/// checking `floor` itself, so a `floor` that isn't one would make this
/// return a non-boundary index -- every current call site's `floor` is `0`
/// or a parser cursor position, both boundaries by construction).
pub(crate) fn floor_char_boundary(s: &str, mut idx: usize, floor: usize) -> usize {
    debug_assert!(
        s.is_char_boundary(floor),
        "floor_char_boundary's own floor={floor} is not a char boundary of {s:?}"
    );
    while idx > floor && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// The largest literal indent `to_json(N)` / `to_yaml(N)` accepts (#4206). Nothing real indents
/// by more than a few; the cap keeps `to_json(4000000000)` from becoming an allocation per level.
const MAX_TO_TEXT_INDENT: usize = 100_000;

/// Parser state.
struct Parser<'a> {
    input: &'a str,
    pos: usize,
    mode: ParserMode,
    /// Whether yq mode accepts jq-only syntax real yq's lexer rejects:
    /// builtins such as `paths`/`getpath` (#1512) and generic postfix `?`
    /// such as `length?` (#3378). Ignored in jq mode, which always accepts it.
    jq_extensions: bool,
    /// Current `Pattern` recursion depth; see [`MAX_PATTERN_DEPTH`].
    pattern_depth: usize,
    /// Computed keys seen in the `Pattern` being parsed, reset as each
    /// top-level pattern begins; see [`MAX_PATTERN_COMPUTED_KEYS`].
    pattern_computed_keys: usize,
    /// How many `\(...)` interpolation slots enclose the cursor; yq's lexer ends a slot at its
    /// first `"` (#5452).
    interp_depth: usize,
    /// Where the last unquoted yq field name ended: no operator was written there (#9078).
    yq_field_name_end: usize,
    /// Where the last `()` after a yq operator ended (0: none yet): an assignment to a metadata
    /// getter written with it is not the refused getter assignment (#9093).
    yq_parens_end: usize,
    /// The traversal after an operator's `()` that was moved before its pipe stage
    /// ([`Self::hoist_yq_min_max_traversal`], #9176): where it starts (0 once it was skipped) and
    /// where it ends.
    yq_min_max_traversal: (usize, usize),
    /// Where each such traversal starts, but for those in the value of an assignment
    /// ([`Self::settle_yq_min_max_value`]). `None` where the traversal is not moved: outside yq mode,
    /// with `--jq-extensions`, and in an expression parsed on its own (`eval`'s text), whose result
    /// may be written to by a program that is not at hand.
    yq_min_max_hoists: Option<Vec<usize>>,
    /// Current `Expr` recursion depth; see [`MAX_EXPR_DEPTH`].
    expr_depth: usize,
    /// The native stack this thread has room for when the parser starts, which a jq program's
    /// nesting ([`EXPR_LEVEL_STACK`] a level) and every binary-operator link of it
    /// ([`CHAIN_LINK_STACK`] a link) are charged against (#7435); `None` where [`MAX_EXPR_DEPTH`]
    /// holds instead: in yq mode, and on a thread whose stack has no room for more than that (no
    /// budget is registered, or a small one), where every chain is held to that limit on its own
    /// as before.
    stack_room: Option<usize>,
    /// The binary-operator links (`+`, `or`, `//`, a postfix `?`, ...) read so far, under
    /// [`Self::stack_room`]: a chain is read in a loop, but it is a left-deep tree that every
    /// walk after the parse recurses down, and the links of a chain in another chain's left operand
    /// add up, so all of them are counted.
    chain_links: usize,
    /// Whether a string bracket key (`.["k"]`) stays an [`Expr::IndexExpr`] rather than folding
    /// into [`Expr::Field`]: set only while yq mode parses a `del(...)` argument (#2126), the one
    /// place the bracket and dotted spellings part ways (`del()` vivifies a `null` behind the
    /// bracket form and not the dotted one). Everywhere else the two stay one AST, so no other
    /// analysis of a program sees a different shape for `.["k"]`.
    keep_bracket_keys: bool,
    /// Every ordinary `Expr::FuncCall` site this parse has built, with the
    /// byte offset of its own identifier (#2085).
    ///
    /// A side table rather than a field on `Expr`: the position is only ever
    /// wanted on the compile-error path, and keeping it out of the AST leaves
    /// `Expr`'s size, `Debug` and `PartialEq` untouched. Recorded in parse
    /// order, which for this recursive-descent parser is source order --
    /// [`collect_call_sites`] sorts and dedupes by offset anyway, so a
    /// rewind-and-retry (#2110/#2237) that re-parses one call cannot produce
    /// a duplicate entry.
    call_sites: Vec<CallSite>,
    /// [`Self::call_sites`]'s sibling for `$name` variable references
    /// (#2734, closing the position-misattribution gap #2085 already fixed
    /// for calls): every `Expr::Var`-producing `$name` occurrence this
    /// parse has built, with the byte offset of its `$` sigil. `$__loc__`/
    /// `$ENV` are never recorded in jq mode — they lower to `Expr::Loc`/`Expr::Env`,
    /// never `Expr::Var`, so they can never be the subject of an unbound-
    /// variable diagnostic in the first place. (Plain yq mode reads both as
    /// ordinary names, #7616 and #7997, and records them like any other.)
    var_sites: Vec<VarSite>,
    /// jq's `check_object_key` errors (#5510), by position: jq's parser records one and keeps
    /// going, so they are reported together at the end (see [`Self::finish`]). Keyed by the
    /// byte offset so a stretch of text the parser reads twice (it backtracks) counts once.
    /// A string literal's bad escapes (#7445) and an interpolated import path (#7710) are
    /// recorded here the same way.
    ///
    /// Nothing returns these on its own: a parse that reaches the end with this non-empty is
    /// only an error through [`Self::finish_all`], so every entry point that builds a `Parser`
    /// to compile a program calls it (the two public ones do).
    deferred_key_errors: BTreeMap<usize, ParseError>,
    /// Where the last recovery from a malformed object entry stops hiding syntax errors (#7716):
    /// the start of the third of jq's tokens after the one the recovery resumed at, or 0. Bison
    /// reports no syntax error until three tokens have been shifted after one it recovered from,
    /// so an error before this offset is not reported ([`Self::recover_object_entry`]).
    recovery_quiet_until: usize,
    /// Where [`Self::lexer_at`] last left jq's lexer (#7716).
    recovery_lexer: Option<JqTokens<'a>>,
    /// [`Self::var_sites`]'s sibling for `break $name` label-break sites
    /// (#2964): every `Expr::Break` the parse has built, with the byte
    /// offset of its `break` keyword. Same shape, same side-table
    /// rationale: the position is only wanted on the compile-error path,
    /// and keeping it out of the AST leaves the break nodes untouched.
    break_sites: Vec<BreakSite>,
    /// Every module-level `def` the parse has built, with its source span
    /// (#3085): the counting scope the resolver's occurrence indexes are
    /// relative to inside a module body.
    def_sites: Vec<DefSite>,
    /// #2036 Direction 3: every identifier that appears anywhere after a
    /// `def` keyword in `input`, computed once by [`collect_def_names`] at
    /// construction. A cheap, deliberately *imprecise* over-approximation
    /// of "names a `def` in this program might shadow a builtin at" -- it
    /// does not track lexical scope (that is `resolve.rs`'s job, done
    /// correctly, once the tree exists) and can include a false positive
    /// (a `def` spelled inside a string literal, say). A false positive
    /// only costs one wasted double-parse at that one call site; it can
    /// never cause an incorrect *answer*, since `resolve.rs`'s own
    /// scope-aware check is what actually decides, for each call site,
    /// whether the name is genuinely in scope there. Consulted only at the
    /// keyword choke points that can produce a shadowable builtin/special
    /// form (see [`Self::parse_shadowable_special_form`] and
    /// [`Self::zero_arity_or_wrong_arity_call`]) -- a program with no
    /// `def`s anywhere pays for one scan of its own source text and
    /// nothing else.
    shadowable_defs: BTreeSet<String>,
    /// #2036: bounds the total number of times
    /// [`Self::retry_shadow_candidate_as_generic_call`]'s own fallback
    /// reparse can fire across this whole parse, so a deeply nested,
    /// arity-mismatched shadow candidate degrades to "stops shadowing past
    /// this depth" instead of the `O(2^depth)` blowup that function's own
    /// doc comment describes.
    ///
    /// **"An ordinary, non-adversarial program never comes close to this"
    /// was false until #2807.** Every one of `try_parse_builtin`'s 27
    /// multi-argument and optional-arity arms used to reach that fallback
    /// for a wrong-arity call under a shadowing `def`, so 65 flat
    /// `def test(a;b;c): a; test(1;2;3)` calls -- or 7 nested ones,
    /// the budget being spent `2^depth` times -- exhausted it and turned a
    /// program jq 1.7.1 accepts into a raw `expected ')', found ';'` parse
    /// error. Those arms now resolve the call in place
    /// ([`Self::builtin_wrong_arity_or_expect`]) and draw nothing from this
    /// budget, which is what makes the claim true again rather than a
    /// larger constant would have: the nested shape is exponential, so
    /// every constant is reachable at some small depth.
    ///
    /// A genuine syntax error inside a dedicated argument parser can still
    /// draw on this budget; the generic reparse rejects it too. Since #2863,
    /// `limit`/`nth`/`skip` accept full first-argument expressions, so a valid
    /// comma argument no longer enters this fallback.
    shadow_retry_budget: usize,
    /// #7739: jq mode, and [`Self::shadowable_defs`] holds a name jq's parser
    /// compiles an operator or a syntactic form into a call to
    /// ([`OPERATOR_CALL_NAMES`]). Only then are those forms built as shadow
    /// candidates; every other program parses them exactly as before.
    shadows_operators: bool,
    /// #4185: how many more parenthesised pair-group attempts
    /// ([`Self::try_parse_yq_pair_group`]) this parse may start.
    ///
    /// A failed attempt rewinds and parses the same text again, so attempts that
    /// fail around other attempts that fail cost `2^depth`
    /// (`{({(...), x: 1}, x: 1)}`). Past the budget a group is parsed as the
    /// parenthesised expression it is, so a program that exhausts it loses only the
    /// pair-group form.
    pair_group_budget: usize,
    /// #2807: the wrong-arity call a [`Self::try_parse_builtin`] arm
    /// resolved in place, handed to its one caller alongside `Ok(None)`.
    ///
    /// That function answers `Result<Option<Builtin>, ParseError>`, and a
    /// wrong-arity call is an `Expr::FuncCall` -- no `Builtin` at all -- so
    /// an arm that has already parsed its arguments and then finds the
    /// boundary wrong ([`Self::builtin_wrong_arity_or_expect`]) has nowhere
    /// to return it. It parks it here and answers `Ok(None)`; `parse_primary_
    /// inner`'s `Ok(None)` arm takes it instead of re-parsing the call from
    /// source.
    ///
    /// #2749: [`Self::parse_required_single_arg`]'s own trailing-`)`
    /// checkpoint is a second, direct writer into this same field (via
    /// `builtin_wrong_arity_or_expect::<Expr>`, the same generic helper
    /// genericized over its answer type for exactly this) -- not merely an
    /// external caller mimicking the signal, as it was before that fix; only
    /// that function's *first* checkpoint (no `(` at all) still rewinds
    /// without touching this field.
    ///
    /// Always `None` between calls: every writer returns immediately after
    /// parking, and the sole caller takes it as the first thing it does.
    wrong_arity_call: Option<Expr>,
    /// #3038: whether the *most recently completed* [`Self::parse_primary_
    /// inner`] call produced jq's grammar notion of a `Term` (true for
    /// everything there except a bare, unparenthesized `if`/`reduce`/
    /// `foreach` -- jq's real grammar has those as `Exp`-level alternatives
    /// that skip `Term` entirely, only becoming one again once wrapped in
    /// `(...)`). [`Self::parse_binding`] reads this right after `parse_
    /// assignment()` returns, immediately before deciding whether a
    /// following `as` is legal, to reject `reduce ... as $z` the way jq
    /// does while still accepting `(reduce ...) as $z`. In jq mode
    /// [`Self::bind_as_if_present`] reads it the same way (#3397), and
    /// *writes* `false` once it has taken a binding: a binding is an `Exp`,
    /// not a Term, and nothing may bind it again.
    ///
    /// Reliable without threading a return value through every precedence
    /// level between `parse_primary` and `parse_binding`: this recursive
    /// descent parses strictly left-to-right, so whichever primary was
    /// parsed *last* before control returns to `parse_binding` is always
    /// the operand immediately to the left of wherever `as` would appear --
    /// exactly the position jq's grammar cares about, however many binary
    /// operators or nesting levels sit above it (`1 + reduce ... as $z`
    /// still needs to reject, since the primary parsed last is the bare
    /// `reduce`, not the `1`).
    ///
    /// Also demoted (not just the three named keywords) by a trailing
    /// generic `?` suppression (`parse_primary_optional`; `error("x")? as
    /// $z` rejects even though `error("x")` alone is a Term -- the
    /// dedicated `.foo?`/`.[0]?` postfix-optional form is unaffected, since
    /// it never reaches that function), and *propagated* rather than fixed
    /// by unary minus and `try`/`catch` (each parses its own operand via a
    /// nested `parse_primary()` call and deliberately skips this function's
    /// own shared "it's a Term" tail on the way out, letting whatever that
    /// nested call already recorded stand).
    ///
    /// **Every arm of `parse_primary_inner` that returns early must set
    /// this explicitly** (either to its own fixed value, or by leaving it
    /// alone to propagate) -- there is no compiler-enforced check tying a
    /// return path to the correct value, and an early draft of this fix
    /// shipped without several of the leaf resets (`.`, `..`, the `[EXPR]`
    /// return path, the parked-wrong-arity-call return path), letting a
    /// stale `false` from a preceding bare `reduce`/`if` leak across a `|`
    /// into an unrelated later stage's own, unrelated `as` check -- caught
    /// only by live-oracle testing across many pipe/operator shapes, not by
    /// the type system. A future arm that omits this needs the same
    /// discipline; there is currently no cheaper substitute that doesn't
    /// widen this to a return-type change through every intervening
    /// precedence level.
    last_primary_is_term: bool,
    /// While an object value (jq's restricted `ExpD`) is parsed, unary minus
    /// covers only its own operand: `'-' ExpD` takes no multiplicative chain,
    /// so `{a: -1 * 2}` is a syntax error in jq (#3397). Cleared inside every
    /// nested [`Parser::parse_expr`], where `-1 * 2` is `-(1 * 2)` as usual.
    expd_operand: bool,
    /// The yq null literals the primary parser has taken that are not spelled `null`, as written:
    /// `~` (#8107) and another case of `null`, such as `Null` or `NULL` (#8182). A bracket key
    /// that is the null literal and took one is spelled so, not `null`.
    spelled_nulls: Vec<&'a str>,
    /// Whether a computed object key spelled `~` names the key `~` (#8125), which only
    /// [`parse_program_spelling_yq_tilde_keys`] asks for.
    spell_tilde_keys: bool,
    /// Whether a metadata write behind a `select` is made as stages ([`with_filtered_meta_stages`]),
    /// which only [`parse_yq_metadata_by_select`] asks for.
    metadata_by_select: bool,
    /// Whether a node's own key is renamed beside writes of literals and over the members of a
    /// collection too ([`with_key_rename_stages`]), which only a reading for one document asks for
    /// ([`parse_yq_own_key_writes`]).
    own_key_writes: bool,
    /// How many `path(f)` arguments enclose the position being parsed. A `$name` stage there is
    /// resolved as a path, where #6821's once-over-the-list rewrite has no oracle (yq's `path` is
    /// nullary), so it is left as it was written.
    in_path_arg: u32,
    /// Whether the outermost completed primary consumed jq's generic `?`.
    /// Navigation optionals inside that primary do not close a `try` body.
    last_primary_ended_generic_optional: bool,
    /// yq mode (#8048): the outermost binary operator whose right side is being parsed, which is
    /// the one yq's tree builder is left short of when a `-` with no left operand turns up
    /// ([`yq_unary_minus`]). yq builds its tree from a postfix stack, so that `-` pops the operand
    /// just before it, and every enclosing operator one further left, until the outermost runs out.
    /// `None` while no operand stands before the cursor: the `-` itself is short. A bare `first`
    /// is refused on the same owner, and only where there is one (#8444). A string
    /// interpolation is a separate parse in yq, so its slot starts from `None` again.
    ///
    /// Set only where it is `None` ([`Self::claim_yq_minus_owner`]), so the outermost claim stands.
    yq_minus_owner: Option<YqMinusOwner>,
    /// yq mode (#8048): where the last arithmetic, comparison or assignment operator began, for
    /// the [`YqMinusOwner::Token`] its right side claims. A field, not a local, so the recursive
    /// frames that read it stay as they were.
    yq_op_at: usize,
    /// yq mode (#8444): the offset just past the last `;` token consumed ([`Self::next`]), or `0`
    /// after a `;` that is no yq operator (a jq-only construct's own separator,
    /// [`Self::forget_yq_semicolon`]). A `;` in a comment is no token, so [`Self::skip_ws`] steps
    /// over comments without recording one, and [`Self::claim_yq_semicolon_owner`] reads this
    /// instead of the text before the cursor.
    last_semicolon_end: usize,
    /// yq mode (#8003): the outermost precedence-40 operator that [`Self::parse_assignment_level`]
    /// just built (`=`, `|=`, `+=`, `-=`, `==`, `!=`, `<`/`<=`/`>`/`>=`, or a metadata assignment).
    /// Cleared after [`Self::parse_assignment_target`] so tighter expressions (including `(...)`
    /// and `*=` at precedence 42) leave it `None`. Read by [`Self::parse_binding`] when `ireduce`
    /// follows.
    yq_forty_op: Option<YqFortyOp>,
    /// yq mode (#8003): true while parsing the right side of a precedence-40 operator
    /// ([`Self::parse_yq_forty_group_operand`]), cleared inside [`Self::parse_assignment_target`]
    /// so parenthesised expressions start fresh. While true, `as` is parsed inside the precedence-40
    /// group (matching yq's right-associative precedence 40) rather than waiting for
    /// [`Self::parse_binding`].
    in_yq_forty_rhs: bool,
    /// yq mode (#8003): true if the last precedence-40 expression parsed by
    /// [`Self::parse_assignment_level`] contained a nested `as` binding inside its right-hand
    /// side (directly or through chained precedence-40 operators like `==` or `=`). Cleared after
    /// [`Self::parse_assignment_target`] so parenthesised expressions do not leak it. Read by
    /// [`Self::try_parse_meta_op`] so metadata assignments propagate yq's `as`-needs-pipe error.
    yq_forty_saw_as: bool,
    /// yq mode (#8439, #8491): monotonic counter for unique synthetic `%key context N` bindings
    /// so nested fan-out pipes and traversals never shadow each other.
    yq_key_context_seq: usize,
    /// yq mode (#9655): whether a bracket was written directly after a `parent` or `parent(n)`
    /// (`parent["k"]`), which yq tells from `parent.k` and the tree does not.
    yq_parent_bracket: bool,
}

/// Where one ordinary function call's identifier begins in the filter source
/// (#2085).
///
/// Produced by [`collect_call_sites`] and consumed only by the CLI's
/// unresolved-call diagnostic, which needs to point at the *call* rather than
/// at any occurrence of the name's spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSite {
    /// The called name, exactly as written at the call site.
    pub name: String,
    /// How many arguments this call site passed.
    ///
    /// Matched alongside `name` so a diagnostic for `f/1` is not attributed to
    /// a *different*, perfectly resolvable `f/2` earlier in the source
    /// (#2085 review, finding 2).
    pub arity: usize,
    /// Byte offset of the identifier's first byte in the parsed source.
    pub offset: usize,
}

/// Every ordinary function-call site in `input`, in source order (#2085).
///
/// Re-parses `input` purely to recover positions the AST does not carry. That
/// is deliberate: this is only ever called on the compile-error path, once,
/// immediately before the process aborts with a diagnostic — so a second parse
/// costs nothing anyone waits on, and in exchange `Expr` keeps its size,
/// `Debug` and `PartialEq` exactly as they are. #2085's own suggested
/// "parallel position table built during parsing, never embedded in `Expr`
/// itself".
///
/// Records only the generic `parse_func_call_or_error` shape — the one that
/// produces a call `resolve.rs` can fail to resolve. A builtin, a special
/// form, or a `def` never reaches that path, so an object key, a
/// `$`-variable, a `.field` or a string that merely spells the same
/// identifier is absent from this table, which is the whole point.
///
/// **It is a table of *calls*, not of *failing* calls**, and it carries no
/// scope information — the parser has none. So a call that resolved perfectly
/// well can still be matched against an unresolved diagnostic for the same
/// name. `arity` narrows that (an `f/1` diagnostic will not take an `f/2`
/// site), but same-name *and* same-arity calls that differ only by lexical
/// scope cannot be told apart *from this table alone*: in `(def f: 1; f) |
/// f` both sites are `f/0` and only the second fails. #2635 closed that gap
/// without needing scope information here — `resolve::check` (which does
/// have scope) now records, per failing call, how many earlier calls to the
/// same `(name, arity)` it already visited (resolved or not), and the
/// reporter uses that count to index straight into this table instead of
/// counting failures on its own.
///
/// Returns whatever was collected before any parse error, since the caller is
/// already reporting a failure and a partial table still beats a text search.
/// Note the parse is *not* guaranteed to succeed here even when the caller's
/// own parse did: the caller may have parsed with different options. Callers
/// pass the same `mode`/`jq_extensions` they used.
pub fn collect_call_sites(input: &str, mode: ParserMode, jq_extensions: bool) -> Vec<CallSite> {
    collect_sites(
        input,
        mode,
        jq_extensions,
        |p| &mut p.call_sites,
        |c| c.offset,
    )
}

/// Where one `$name` variable reference begins in the filter source (#2734).
///
/// [`CallSite`]'s sibling: produced by [`collect_var_sites`] and consumed
/// only by the CLI's unbound-variable diagnostic, which needs to point at
/// the actual reference rather than at any occurrence of the name's
/// spelling — a plain text search for `${name}` can land inside a string
/// literal, or on an earlier, genuinely *bound* occurrence of the same
/// name, neither of which is the failing reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarSite {
    /// The referenced name, without the `$` sigil (matching `Expr::Var`'s
    /// own storage).
    pub name: String,
    /// Byte offset of the `$` sigil in the parsed source.
    pub offset: usize,
}

/// Every `$name` variable-reference site in `input`, in source order (#2734).
///
/// [`collect_call_sites`]'s sibling, same reasoning: a second parse, purely
/// to recover a position the AST does not carry, only ever run once on the
/// compile-error path immediately before the process aborts.
///
/// Like `call_sites`, this is a table of *references*, not of *failing*
/// references, and carries no scope information itself -- a `$x` that
/// resolved perfectly well can still be matched against an unbound-variable
/// diagnostic for the same name if indexed naively. `CallSite`'s own doc
/// comment records the identical shape for calls, closed there by #2635's
/// `occurrence_index`; `UnboundVar` (`resolve.rs`) carries the same
/// scope-aware count in its own `occurrence` field, computed the same way
/// (#3085) -- #3107 was the reporter side (`jq_runner/compile_errors.rs`'s
/// `report_unbound_var` call site) not consuming it yet, indexing this table
/// with a failures-only counter instead. This table also closes the more
/// common and more misleading case on its own: a name that merely spells
/// the same as an unrelated string-literal occurrence, which it excludes by
/// construction (only real `$name` reference sites are ever pushed).
pub fn collect_var_sites(input: &str, mode: ParserMode, jq_extensions: bool) -> Vec<VarSite> {
    collect_sites(
        input,
        mode,
        jq_extensions,
        |p| &mut p.var_sites,
        |v| v.offset,
    )
}

/// A `break $name` site in a parsed filter, with the byte offset of its
/// `break` keyword (#2964).
///
/// Consumed only by the CLI's unbound-label diagnostic, which needs to point
/// at the genuinely failing `break` — a bare text search for `break ${name}`
/// can land inside a string literal, or on an earlier, genuinely *bound*
/// break under an enclosing `label $name`, neither of which is the failing
/// one (#2635's sibling limitation, see [`VarSite`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakSite {
    /// The broken label's name, without the `$` sigil (matching `Expr::Break`'s
    /// own storage).
    pub name: String,
    /// Byte offset of the `break` keyword in the parsed source.
    pub offset: usize,
}

/// Every `break $name` site in `input`, in source order (#2964).
///
/// [`collect_var_sites`]'s sibling, same reasoning: a second parse, purely to
/// recover a position the AST does not carry, only ever run once on the
/// compile-error path immediately before the process aborts.
///
/// Like `var_sites`, this is a table of *all* `break` sites, bound or not,
/// with no scope information. The occurrence index
/// (`jq::UnresolvedLabel::occurrence`) is what fingers the failing one when
/// two same-named breaks differ only by lexical scope — "this break is under
/// an enclosing `label $x`, that one is not" cannot be told apart by offset
/// alone. `resolve.rs` counts the breaks inside unreferenced `def` bodies
/// too, although it does not diagnose them (#2740, #3085), so the index
/// lines up with this table. String-literal decoys and bound breaks earlier
/// in source are handled by construction.
pub fn collect_break_sites(input: &str, mode: ParserMode, jq_extensions: bool) -> Vec<BreakSite> {
    collect_sites(
        input,
        mode,
        jq_extensions,
        |p| &mut p.break_sites,
        |b| b.offset,
    )
}

/// A module-level `def` in a parsed module, with its source span (#3085).
///
/// Inside a module body the resolver counts call, variable and break sites
/// per module-level def rather than per file (`jq::ModuleDef`), because the
/// loader does not always splice a module's full def list: a dependency's
/// link run keeps only the defs something references. Counting per def
/// keeps an occurrence index pointing at the same physical site no matter
/// which of its siblings a given copy kept, and this table is what the CLI
/// narrows a site table to before indexing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefSite {
    /// The def's name, as written.
    pub name: String,
    /// How many parameters the def declares.
    pub arity: usize,
    /// Byte offset of the `def` keyword.
    pub offset: usize,
    /// Byte offset just past the def's closing `;`.
    pub end: usize,
}

/// Every module-level `def` in `input`, in source order (#3085) -- the
/// span table [`DefSite`] describes. Same second-parse reasoning as
/// [`collect_call_sites`].
pub fn collect_def_sites(input: &str, mode: ParserMode, jq_extensions: bool) -> Vec<DefSite> {
    collect_sites(
        input,
        mode,
        jq_extensions,
        |p| &mut p.def_sites,
        |d| d.offset,
    )
}

/// Shared body for [`collect_call_sites`]/[`collect_var_sites`]/
/// [`collect_break_sites`]: parse `input` once, take one `Vec<T>` field off
/// the parser via `field`, then sort and dedup it by `offset` -- the three
/// callers differed only in which field and which element type, so a future
/// fourth site table (any diagnostic kind needing a position `Expr` does not
/// carry) is one `field`/`offset` pair here rather than a fourth copy of the
/// parse-take-sort-dedup shape.
fn collect_sites<'a, T>(
    input: &'a str,
    mode: ParserMode,
    jq_extensions: bool,
    field: impl for<'p> FnOnce(&'p mut Parser<'a>) -> &'p mut Vec<T>,
    offset: impl Fn(&T) -> usize,
) -> Vec<T> {
    let mut parser = Parser::with_mode_and_extensions(input, mode, jq_extensions);
    let _ = parser.parse_program();
    let mut sites = core::mem::take(field(&mut parser));
    crate::util::sort::sort_slice_by_key(&mut sites, &offset);
    sites.dedup_by_key(|t| offset(t));
    sites
}

/// See [`Parser::shadow_retry_budget`].
const SHADOW_RETRY_BUDGET: usize = 64;

/// yq's zero-argument operators, written bare, that its parser lets nothing traverse (#9078):
/// `length.b` and `tag[0]` are `bad expression`. `length().b` (but for
/// [`YQ_PARENS_END_THE_TERM`]), `(length).b` and `length | .b` are read. Probed one by one against
/// yq v4.53.3.
const YQ_BARE_ENDS_THE_TERM: &[&str] = &[
    "length",
    "type",
    "tag",
    "kind",
    "key",
    "line",
    "column",
    "style",
    "anchor",
    "alias",
    "line_comment",
    "lineComment",
    "linecomment",
    "head_comment",
    "headComment",
    "headcomment",
    "foot_comment",
    "footComment",
    "footcomment",
    "to_string",
    "to_number",
    "tonumber",
    "tostring",
    "to_json",
    "tojson",
    "to_yaml",
    "toyaml",
    "to_props",
    "toprops",
    "to_csv",
    "tocsv",
    "to_tsv",
    "totsv",
    "to_xml",
    "toxml",
    "from_yaml",
    "fromyaml",
    "from_json",
    "fromjson",
    "from_xml",
    "fromxml",
    "from_props",
    "fromprops",
    "from_csv",
    "fromcsv",
    "from_tsv",
    "fromtsv",
    "from_entries",
    "fromentries",
    "fromEntries",
    "add",
    "min",
    "max",
    "any",
    "all",
    "not",
    "document_index",
    "documentIndex",
    "documentindex",
    "di",
    "file_index",
    "fileIndex",
    "fileindex",
    "fi",
    "filename",
    "fileName",
    "file_name",
    "trim",
    "upcase",
    "downcase",
    "now",
    "root",
    "is_key",
    "iskey",
    "from_unix",
    "fromunix",
    "to_unix",
    "tounix",
    "env",
    "envsubst",
    "array_to_map",
    "array_tomap",
    "arrayto_map",
    "arraytomap",
    "@json",
    "@yaml",
    "@base64",
    "@base64d",
    "@csv",
    "@tsv",
    "@props",
    "@sh",
    "@uri",
    "@urid",
    "@xml",
    "@xmld",
    "@yamld",
    "@jsond",
    "@propsd",
    "@csvd",
    "@tsvd",
];

/// The operators of [`YQ_BARE_ENDS_THE_TERM`] whose `OP().b` is refused too (#9176). yq reads
/// `X | min().b` as `X.b | min` (its `min` and `max` bind looser than its `.`), which is read only
/// where [`Parser::hoist_yq_min_max_traversal`] can write it that way, and has no `add` or
/// `env()`. `root().b` is allowed read-only by [`Parser::read_after_yq_bare_operator`].
const YQ_PARENS_END_THE_TERM: &[&str] = &["min", "max", "add", "env"];

/// yq's other zero-argument operators, which take a traversal as well as empty parentheses.
const YQ_BARE_TAKES_A_TRAVERSAL: &[&str] = &[
    "keys",
    "sort",
    "unique",
    "reverse",
    "flatten",
    "first",
    "explode",
    "to_entries",
    "toentries",
    "toEntries",
    "path",
    "parent",
    "splitDoc",
    "split_doc",
    "splitdoc",
    "pivot",
    "shuffle",
];

/// The other spellings yq's lexer accepts for an operator this parser spells with underscores
/// (#6078): `line_?comment|lineComment` is `line_comment`, `linecomment` and `lineComment`; a
/// rule such as `to_?entries|toEntries` adds `toentries` and `toEntries` to `to_entries`. Read
/// from the rule table of `pkg/yqlib/lexer_participle.go` (v4.53.3). Yq mode only: jq has none of
/// them, and `succinctly jq 'groupby(.)'` stays an undefined function.
const YQ_SPELLINGS: &[(&str, &[&str])] = &[
    ("line_comment", &["lineComment", "linecomment"]),
    ("head_comment", &["headComment", "headcomment"]),
    ("foot_comment", &["footComment", "footcomment"]),
    ("document_index", &["documentIndex", "documentindex"]),
    ("file_index", &["fileindex"]),
    ("is_key", &["iskey"]),
    ("filename", &["fileName", "file_name"]),
    ("split_doc", &["splitDoc", "splitdoc"]),
    ("map_values", &["mapvalues"]),
    ("group_by", &["groupby"]),
    ("sort_by", &["sortby"]),
    ("unique_by", &["uniqueby"]),
    ("sort_keys", &["sortkeys"]),
    ("to_entries", &["toentries", "toEntries"]),
    ("from_entries", &["fromentries", "fromEntries"]),
    ("with_entries", &["withentries", "withEntries"]),
    ("from_unix", &["fromunix"]),
    ("to_unix", &["tounix"]),
    (
        "array_to_map",
        &["array_tomap", "arrayto_map", "arraytomap"],
    ),
    // #6985: `to_?csv`, `to_?tsv`, `to_?props`, `load_?str|str_?load` and `load_?base64`.
    ("to_csv", &["tocsv"]),
    ("to_tsv", &["totsv"]),
    ("to_props", &["toprops"]),
    // #6998: the codec operators `from_?props|csv|tsv|xml`, `to_?xml`, `load_?props|xml`.
    ("from_props", &["fromprops"]),
    ("from_csv", &["fromcsv"]),
    ("from_tsv", &["fromtsv"]),
    ("from_xml", &["fromxml"]),
    ("to_xml", &["toxml"]),
    ("load_props", &["loadprops"]),
    ("load_xml", &["loadxml"]),
    ("load_str", &["loadstr", "str_load", "strload"]),
    ("load_base64", &["loadbase64"]),
];

/// The other spellings of `keyword` in yq mode: none for most.
fn yq_spellings_of(keyword: &str) -> impl Iterator<Item = &'static str> {
    YQ_SPELLINGS
        .iter()
        .find(|(canonical, _)| *canonical == keyword)
        .map_or(&[][..], |(_, spellings)| *spellings)
        .iter()
        .copied()
}

/// The yq metadata-assignment keywords (#798): `PATH <slot> = value` /
/// `PATH <slot> |= filter` selects the assign variant when one of these is
/// immediately followed by `=`/`|=`. Shared by `Parser::try_parse_meta_op`
/// and `Parser::peeks_meta_op_keyword_then_assign` (the latter stops the
/// leading-`.` handler from swallowing one of these as an ordinary field
/// name, e.g. `. style = "flow"` addressing the root's own style rather than
/// a field named `style`).
const META_OP_KEYWORDS: &[(&str, MetaSlot, YqFortyOp)] = &[
    (
        "line_comment",
        MetaSlot::LineComment,
        YqFortyOp::AssignComment,
    ),
    (
        "head_comment",
        MetaSlot::HeadComment,
        YqFortyOp::AssignComment,
    ),
    (
        "foot_comment",
        MetaSlot::FootComment,
        YqFortyOp::AssignComment,
    ),
    ("comments", MetaSlot::Comments, YqFortyOp::AssignComment),
    ("style", MetaSlot::Style, YqFortyOp::AssignStyle),
    ("tag", MetaSlot::Tag, YqFortyOp::AssignTag),
    // yq's `type` is another spelling of `tag` (#10258).
    ("type", MetaSlot::Tag, YqFortyOp::AssignTag),
    ("anchor", MetaSlot::Anchor, YqFortyOp::AssignAnchor),
    ("alias", MetaSlot::Alias, YqFortyOp::AssignAlias),
];

/// The variable [`bind_retrying_value_arg`] binds a builtin's argument to. Not spellable in
/// source (no jq identifier starts with `%`), so it cannot capture or shadow a user's.
const VALUE_ARG_VAR: &str = "%arg";

/// Whether a `,` sits in the flat stages of `expr`: a comma itself, or a stage of a pipe, a
/// parenthesis or the body of an `as` binding. A comma inside a construction (`[a, b]`) or a call's
/// argument is its own context, which no walk over a list reaches (#6770).
fn has_flat_union(expr: &Expr) -> bool {
    match expr {
        Expr::Comma(_) => true,
        Expr::Paren(inner) => has_flat_union(inner),
        Expr::Pipe(stages) => stages.iter().any(has_flat_union),
        Expr::As { body, .. } => has_flat_union(body),
        _ => false,
    }
}

/// Whether a pipe in `expr` has a stage after its first that yq answers once over an empty context
/// list (#6943, [`yq_stage_can_reemit`](super::eval::yq_stage_can_reemit)): `select(c) | "x"` is `"x"`
/// when `c` holds for no member, where each member's own run of it would answer nothing. Looks
/// through parentheses and nested pipes as [`has_flat_union`] does.
pub(super) fn has_flat_reemit_stage(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => has_flat_reemit_stage(inner),
        Expr::Pipe(stages) => stages.iter().enumerate().any(|(at, stage)| {
            (at > 0 && super::eval::yq_stage_can_reemit(stage)) || has_flat_reemit_stage(stage)
        }),
        _ => false,
    }
}

/// The target of a marked dotless computed-key bracket (`$v[$i]`, `($y.b)[.x]`, #8933), or `None`
/// for an unmarked `IndexExpr` (`$v.[$i]`, `$v.b[$i]`) or any other expression.
fn yq_dotless_index_target(stage: &Expr) -> Option<&Expr> {
    let inner = stage.yq_dotless_index_expr()?;
    match super::eval::unwrap_paren(inner) {
        Expr::IndexExpr { target, .. } => Some(target),
        Expr::Optional(opt) => match super::eval::unwrap_paren(opt) {
            Expr::IndexExpr { target, .. } => Some(target),
            _ => None,
        },
        _ => None,
    }
}

/// Whether `stage` is a bare `$name`, a marked dotless computed-key traversal rooted at one
/// (`$v[$i]`, `$v[.k]`, `($v.b)[.x]`, #8933), or a pipe or parenthesised pipe that starts with
/// one (`$v`, `($v)`, `$v | keys`, `$v.a`). `$ENV` and `$ARGS` are not variables of yq's, so
/// under `--jq-extensions` (`env_args_pseudo`), where they are jq's environment and arguments
/// objects, they are left out; without it they are names like any other (#7616: `1 as $ENV |
/// (1, 2) | $ENV` is one `1` in yq).
fn yq_stage_head_var(stage: &Expr, env_args_pseudo: bool) -> bool {
    if let Some(target) = yq_dotless_index_target(stage) {
        return yq_stage_head_var(target, env_args_pseudo);
    }
    match stage {
        Expr::Paren(inner) => yq_stage_head_var(inner, env_args_pseudo),
        Expr::Pipe(stages) => stages
            .first()
            .is_some_and(|stage| yq_stage_head_var(stage, env_args_pseudo)),
        Expr::Var(name) => !(env_args_pseudo && matches!(name.as_str(), "ENV" | "ARGS")),
        _ => false,
    }
}

/// Whether `stage` answers exactly one node per input: `.`, a field, an index, a variable, a write,
/// and parentheses or pipes of those.
fn yq_stage_single_valued(stage: &Expr) -> bool {
    match stage {
        Expr::Identity | Expr::Field(_) | Expr::Index { .. } | Expr::Var(_) => true,
        // A write answers its input once, and rebinds the variable it wrote through for the stages
        // after it (#2643: `.a as $y | $y.b = 5 | $y` reads the changed copy), which a discarded
        // prefix would hide from them.
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::MetaAssign { .. }
        | Expr::Builtin(Builtin::Del(_)) => true,
        Expr::Paren(inner) => yq_stage_single_valued(inner),
        Expr::Pipe(stages) => stages.iter().all(yq_stage_single_valued),
        _ => false,
    }
}

/// Whether `stage` is one [`yq_var_stage_once`] answers once: a bare `$name` (#6821), or
/// `env(NAME)` / `strenv(NAME)` (#7996) or `now` (#8007), whose handler returns one node for its
/// whole context without reading it, a `with_dtf(LAYOUT; E)` whose `E` starts with such a stage
/// (#8028, [`yq_once_wrapper_body`]), or a pipe or parenthesised pipe that starts with one.
fn yq_stage_head_once(stage: &Expr, env_args_pseudo: bool) -> bool {
    if let Some(target) = yq_dotless_index_target(stage) {
        return yq_stage_head_once(target, env_args_pseudo);
    }
    match stage {
        Expr::Paren(inner) => yq_stage_head_once(inner, env_args_pseudo),
        Expr::Pipe(stages) => stages
            .first()
            .is_some_and(|stage| yq_stage_head_once(stage, env_args_pseudo)),
        Expr::Builtin(Builtin::EnvObject(_) | Builtin::StrEnv(_) | Builtin::Now) => true,
        other => match yq_once_wrapper_body(other) {
            Some(body) => yq_stage_head_once(body, env_args_pseudo),
            None => yq_stage_head_var(other, env_args_pseudo),
        },
    }
}

/// Visits the stages `stage` is made of once nested pipes are spliced in (`A | (B | C)` is
/// `A | B | C`), in order, until `visit` answers `true`; whether it did. Preserves 1-stage
/// dotless-bracket sentinels ([`Expr::is_yq_dotless_sentinel`], #8053, #8933) and keeps a
/// parenthesised pipe intact when a dotless bracket immediately follows it (`($y.b)[-5]`). The
/// one definition of a flat stage list, which [`yq_splice_stage`] collects and
/// [`yq_once_wrapper_splits`] scans.
fn yq_visit_flat_stages(stage: &Expr, visit: &mut dyn FnMut(&Expr) -> bool) -> bool {
    match stage {
        marked if marked.is_yq_dotless_sentinel() => visit(marked),
        // `((A | B))` is `A | B` too, however many parentheses stand around it.
        Expr::Paren(inner)
            if !super::eval::unwrap_paren(inner).is_yq_dotless_sentinel()
                && matches!(super::eval::unwrap_paren(inner), Expr::Pipe(_)) =>
        {
            yq_visit_flat_stages(inner, visit)
        }
        Expr::Pipe(inner) => {
            // Keep a parenthesised pipe intact when followed directly by a dotless bracket
            // (`($y.b)[-5]`, `($y | .b)[0]`, `($y[0])[0]`, #8933) so the bracket stays attached
            // to the parenthesised target rather than landing behind `.b`.
            let keep_head_paren = inner.len() >= 2
                && matches!(
                    &inner[0],
                    Expr::Paren(p)
                        if !super::eval::unwrap_paren(p).is_yq_dotless_sentinel()
                            && matches!(super::eval::unwrap_paren(p), Expr::Pipe(_))
                )
                && inner[1].yq_dotless_bracket().is_some();
            if keep_head_paren {
                visit(&inner[0]) || inner[1..].iter().any(|s| yq_visit_flat_stages(s, visit))
            } else {
                inner.iter().any(|stage| yq_visit_flat_stages(stage, visit))
            }
        }
        other => visit(other),
    }
}

/// The flat stages of `stage` ([`yq_visit_flat_stages`]), appended to `out`.
fn yq_splice_stage(stage: &Expr, out: &mut Vec<Expr>) {
    yq_visit_flat_stages(stage, &mut |stage| {
        out.push(stage.clone());
        false
    });
}

/// Whether the flat stage at `index` of a `with_dtf` body is where [`yq_once_wrapper_split`] cuts
/// it: a once-stage after the first ([`yq_stage_head_once`]; a first one makes the whole call a
/// once-stage), or a `with_dtf` that is cut itself.
fn yq_once_wrapper_cuts_at(index: usize, stage: &Expr, env_args_pseudo: bool) -> bool {
    (index > 0 && yq_stage_head_once(stage, env_args_pseudo))
        || yq_once_wrapper_splits(stage, env_args_pseudo)
}

/// Whether `stage` is a `with_dtf(LAYOUT; P | O | R)` whose once-stage `O` comes after other stages
/// `P` (#8028): yq runs `P` over every node of the context, then `O` once, so `[.s[] |
/// with_dtf("2006"; test("A") | now)]` is one timestamp and `[.x[] | with_dtf("2006"; split("x") |
/// now)]` over integers raises `cannot split`. Allocation-free, for the checks every pipe makes.
fn yq_once_wrapper_splits(stage: &Expr, env_args_pseudo: bool) -> bool {
    let Some(body) = yq_once_wrapper_body(super::eval::unwrap_paren(stage)) else {
        return false;
    };
    if yq_stage_head_once(body, env_args_pseudo) {
        return false;
    }
    let mut index = 0;
    yq_visit_flat_stages(body, &mut |stage| {
        let cut = yq_once_wrapper_cuts_at(index, stage, env_args_pseudo);
        index += 1;
        cut
    })
}

/// A `with_dtf` [`yq_once_wrapper_splits`] answers, cut in two at its once-stage:
/// `with_dtf(L; P | O | R)` is `with_dtf(L; P)`, which the rewrite runs over every node for its
/// errors, and `with_dtf(L; O | R)`, a once-stage. A `with_dtf` standing at the cut is cut itself:
/// `with_dtf(L; with_dtf(M; P | O))` is `with_dtf(L; with_dtf(M; P))` and
/// `with_dtf(L; with_dtf(M; O))`. Both halves run under the layout, as the body does in yq.
fn yq_once_wrapper_split(stage: &Expr, env_args_pseudo: bool) -> Option<(Expr, Expr)> {
    if !yq_once_wrapper_splits(stage, env_args_pseudo) {
        return None;
    }
    let Expr::Builtin(Builtin::WithDtf(layout, body)) = super::eval::unwrap_paren(stage) else {
        return None;
    };
    let mut before = Vec::new();
    yq_splice_stage(body, &mut before);
    let at = before
        .iter()
        .enumerate()
        .position(|(index, stage)| yq_once_wrapper_cuts_at(index, stage, env_args_pseudo))?;
    let mut after = before.split_off(at);
    if let Some((inner_before, inner_after)) = yq_once_wrapper_split(&after[0], env_args_pseudo) {
        before.push(inner_before);
        after[0] = inner_after;
    }
    let half = |stages: Vec<Expr>| {
        Expr::Builtin(Builtin::WithDtf(
            layout.clone(),
            Box::new(Expr::pipe(stages)),
        ))
    };
    Some((half(before), half(after)))
}

/// #8078: `with_dtf(LAYOUT; E)` as the parenthesis `(E)` when `LAYOUT` is a literal and `E` only
/// navigates ([`is_pure_navigation`]), and the call itself otherwise (`Err`). yq's
/// `withDateTimeFormat` (`operator_datetime.go`, v4.53.3) reads the layout over the context and
/// returns `GetMatchingNodes(context, E)`, which is what a parenthesis returns: navigation reads no
/// layout, and a literal layout cannot raise, so the two are one program, and every route takes it
/// as the parenthesis (the document's own nodes, with their comments, anchors and alias marks, and
/// their paths for a write). Over `# head` / `a: &x 1 # c` / `b: *x`, `with_dtf("2006"; .b)` is
/// `*x` and `with_dtf("2006"; .)` the document as read. A layout that may raise (`$name`, `env(X)`,
/// `.fmt`, `error(m)`) keeps the call, as does a body that reads one (`format_datetime`, `now`, a
/// comparison).
fn yq_with_dtf_that_only_navigates(builtin: Builtin) -> Result<Expr, Builtin> {
    match builtin {
        Builtin::WithDtf(layout, body)
            if matches!(super::eval::unwrap_paren(&layout), Expr::Literal(_))
                && is_pure_navigation(&body) =>
        {
            Ok(Expr::Paren(body))
        }
        other => Err(other),
    }
}

/// Whether an update's body may write to the node it is given where only the update can apply it
/// (#9222): a delete of the node (`del(.)`, `select(f) | del(.)`, `del(line)`, `del(select(f))`),
/// which removes it from its container, or a metadata write (`. line_comment="x"`). A `del` in a
/// `|=` of something else deletes from that (`.q |= del(.)`), and one in a `map` from a new node.
/// A collect evaluates its members over the same node, so `[del(.)]` deletes it too.
fn yq_body_writes_past_its_value(body: &Expr) -> bool {
    use super::walk::{search_subexpr, Visit};
    fn may_name_the_input(target: &Expr) -> bool {
        let passes_on = |stage: &Expr| {
            super::eval::yq_del_names_input(stage)
                || matches!(
                    super::eval::unwrap_paren(stage),
                    Expr::Builtin(Builtin::Select(_))
                        | Expr::RecursiveDescent
                        | Expr::RecursiveDescentWithKeys
                )
        };
        match target {
            Expr::Paren(inner) | Expr::Optional(inner) => may_name_the_input(inner),
            Expr::Comma(branches) => branches.iter().any(may_name_the_input),
            Expr::Pipe(stages) => stages.iter().all(may_name_the_input),
            Expr::Alternative(left, right) => may_name_the_input(left) || may_name_the_input(right),
            other => passes_on(other),
        }
    }
    search_subexpr(body, &mut |e: &Expr| match e {
        Expr::Builtin(Builtin::Del(target)) if may_name_the_input(target) => Visit::Found,
        // `explode` is not one: yq's update over a `null` container answers `[]`, and its stage fails.
        Expr::MetaAssign {
            slot: MetaSlot::Explode,
            ..
        } => Visit::Skip,
        Expr::MetaAssign { .. } => Visit::Found,
        Expr::Update { path, .. } if !may_name_the_input(path) => Visit::Skip,
        Expr::Builtin(Builtin::Map(_) | Builtin::MapValues(_)) => Visit::Skip,
        _ => Visit::Descend,
    })
}

/// yq's `map_values(f)` as what it stands for, `.[] |= f` (#9222), read as the parser reads that
/// update ([`Parser::finish_update`]): the update removes a value its body deletes and keeps a
/// metadata write, which the builtin's own evaluation, a new container of the body's answers, cannot.
#[inline(never)]
fn yq_map_values_update(body: &Expr) -> Expr {
    if let Some(stages) = with_meta_stages(&Expr::Iterate, body, false, false) {
        return stages;
    }
    Expr::Update {
        path: Box::new(Expr::Iterate),
        filter: Box::new(update_body_effect(body).unwrap_or_else(|| body.clone())),
    }
}

/// A yq-mode builtin call as the parser keeps it: the parenthesis a navigating `with_dtf` stands
/// for ([`yq_with_dtf_that_only_navigates`]), else the call with its retrying value argument bound
/// ([`bind_retrying_value_arg`]) and a union body mapped over the list
/// ([`yq_map_union_body_over_the_list`]).
#[inline(never)] // out of line, so its `Result<Expr, Builtin>` temporary does not grow the recursive primary-parse frame (#8078; the #2091 def-nesting canary)
fn yq_builtin_call(
    builtin: Builtin,
    var_stage_once: bool,
    env_args_pseudo: bool,
    next_var: &mut usize,
) -> Expr {
    if let Builtin::MapValues(body) = &builtin {
        let settled = settle_dels(body);
        let unknown = settled.unknown;
        let settled = settled.body;
        let body = settled.as_ref().unwrap_or(body);
        // A `del` with no known answer keeps the builtin's own evaluation.
        if !unknown && yq_body_writes_past_its_value(body) {
            return yq_map_values_update(body);
        }
        // A comma of writes is read as it is in an update's body: each of them is made.
        if let Some(body) = update_body_effect(body).or(settled) {
            return Expr::Builtin(Builtin::MapValues(Box::new(body)));
        }
    }
    match yq_with_dtf_that_only_navigates(builtin) {
        Ok(paren) => paren,
        Err(builtin) => yq_map_union_body_over_the_list(
            bind_retrying_value_arg(builtin),
            var_stage_once,
            env_args_pseudo,
            next_var,
        ),
    }
}

/// Whether `expr` is, or holds as a stage of its pipes, a stage [`yq_stage_head_once`] answers (a
/// bare `$name` (#6821), `env(NAME)`, `strenv(NAME)`, `now` or a `with_dtf` that starts with one),
/// or a `with_dtf` [`yq_once_wrapper_splits`] cuts. Looks through parentheses and nested pipes as
/// [`yq_has_flat_built_once_stage`] does, and stops at an `as` body: `. as $w | $v` is one `$v` per
/// node in yq.
fn has_flat_once_stage(expr: &Expr, env_args_pseudo: bool) -> bool {
    match expr {
        Expr::Paren(inner) => has_flat_once_stage(inner, env_args_pseudo),
        marked if marked.is_yq_dotless_sentinel() => yq_stage_head_once(marked, env_args_pseudo),
        Expr::Pipe(stages) => {
            stages
                .windows(2)
                .any(|pair| super::eval::match_yq_var_stage_once_branch(pair).is_some())
                || stages
                    .iter()
                    .any(|stage| has_flat_once_stage(stage, env_args_pseudo))
        }
        other => {
            yq_stage_head_once(other, env_args_pseudo)
                || yq_once_wrapper_splits(other, env_args_pseudo)
        }
    }
}

/// Whether a `select` condition reads only the node it is given (#6860), not where the node stands:
/// the rewrite below runs the `select` from each printed node down, where `key`, `path`, `parent`,
/// `line`, `column` and `document_index` would no longer see the position they see in the whole list.
fn reads_only_the_value(cond: &Expr) -> bool {
    if super::eval::needs_path_context(cond) {
        return false;
    }
    let text = format!("{cond:?}");
    !["Builtin(Line)", "Builtin(Column)", "Builtin(DocumentIndex)"]
        .iter()
        .any(|reader| text.contains(reader))
}

/// Whether [`yq_assignment_over_list`] would rewrite `stage`, without building it.
fn is_assignment_over_list(stage: &Expr) -> bool {
    match stage {
        Expr::Paren(inner) => is_assignment_over_list(inner),
        Expr::Update { .. } => true,
        Expr::Assign { value, .. } | Expr::CompoundAssign { value, .. } => is_literal_rhs(value),
        _ => false,
    }
}

/// A right side yq reads once for the list and this evaluator at each node, so only a constant is
/// the same in both: a literal, `[]`, `{}` and the constant collections.
fn is_literal_rhs(value: &Expr) -> bool {
    match value {
        Expr::Literal(_) => true,
        Expr::Paren(inner) => is_literal_rhs(inner),
        Expr::Array(inner) => is_literal_rhs(inner),
        Expr::Comma(items) => items.iter().all(is_literal_rhs),
        Expr::Object(entries) => entries.iter().all(|entry| {
            matches!(entry.key, ObjectKey::Literal(_)) && is_literal_rhs(&entry.value)
        }),
        _ => false,
    }
}

/// #6860: `stage` as an assignment over another target, when it is one yq runs once over the whole
/// list: `|=` (its filter runs at each target, as in yq) and `=` or a compound form with a literal
/// right side (yq reads that side once for the list and this evaluator at each node, so only a
/// literal is the same in both). Returns the stage's own target and the assignment rebuilt over
/// `retarget`.
fn yq_assignment_over_list(stage: &Expr, retarget: impl FnOnce(&Expr) -> Expr) -> Option<Expr> {
    match stage {
        Expr::Paren(inner) => yq_assignment_over_list(inner, retarget),
        Expr::Update { path, filter } => Some(Expr::Update {
            path: Box::new(retarget(path)),
            filter: filter.clone(),
        }),
        Expr::Assign { path, value } if is_literal_rhs(value) => Some(Expr::Assign {
            path: Box::new(retarget(path)),
            value: value.clone(),
        }),
        Expr::CompoundAssign { op, path, value } if is_literal_rhs(value) => {
            Some(Expr::CompoundAssign {
                op: *op,
                path: Box::new(retarget(path)),
                value: value.clone(),
            })
        }
        _ => None,
    }
}

/// #6860: yq's pipe evaluates its right side once over the whole list its left side produced, so an
/// assignment after `..` writes every node it selects across the list before any node is printed,
/// and each node of the list is then printed as that update left it: `.. | select(tag == "!!int")
/// |= . + 1` answers the document with every int incremented, then each node of it, itself updated.
/// Run per node, the first result (the document, which holds all the others) came out as it was read.
///
/// A node of the list holds every other node of the list below it, so what yq prints for it is the
/// node with every target below it written: `A | .. | B | lhs |= f` (`A` navigation, `B` `select`s)
/// is `A | .. | B | ((.. | B | lhs) |= f)`, the target taken from the node and down. The list is
/// still read from the document as it was, so a node that the update moves (`|= reverse` over a
/// sequence's items) is printed where it was, as yq prints the node it holds. Only that shape
/// qualifies: one `..`, navigation before it, `select`s after it.
fn yq_assign_after_descent(stages: Vec<Expr>) -> Vec<Expr> {
    // `A | .. | B`: the index of the one `..`, with navigation before it and `select`s after it.
    fn descent_prefix(prefix: &[Expr]) -> Option<usize> {
        let at = prefix.iter().position(|stage| {
            matches!(
                stage,
                Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys
            )
        })?;
        let shaped = prefix[..at].iter().all(is_navigation_expr)
            && prefix[at + 1..].iter().all(|stage| {
                matches!(stage, Expr::Builtin(Builtin::Select(cond)) if reads_only_the_value(cond))
            });
        shaped.then_some(at)
    }
    let Some((at, descent)) = (1..stages.len()).find_map(|i| {
        let descent = descent_prefix(&stages[..i])?;
        is_assignment_over_list(&stages[i]).then_some((i, descent))
    }) else {
        return stages;
    };
    let mut target = stages[descent..at].to_vec();
    let Some(update) = yq_assignment_over_list(&stages[at], |path| {
        target.push(path.clone());
        Expr::Paren(Box::new(Expr::pipe(target.clone())))
    }) else {
        return stages;
    };
    let mut out = stages[..at].to_vec();
    out.push(update);
    out.extend_from_slice(&stages[at + 1..]);
    out
}

/// The yq-only rewrites of a whole program's body.
fn yq_finish_expr(mut expr: Expr) -> Expr {
    if any_subexpr(&expr, &mut |e| matches!(e, Expr::Builtin(Builtin::Del(_)))) {
        yq_pass_on_child_self_del(&mut expr, false);
    }
    reencode::yq_chomp_reencoded(yq_split_whole_program(expr))
}

/// Whether `expr` answers for every input it is given: `.` and what is computed from it, but no
/// path or `select`, which can reach nothing.
fn yq_always_answers(expr: &Expr) -> bool {
    match expr {
        Expr::Identity | Expr::Not => true,
        Expr::Paren(inner) => yq_always_answers(inner),
        Expr::Pipe(stages) => stages.iter().all(yq_always_answers),
        Expr::Arithmetic { left, .. }
        | Expr::Compare { left, .. }
        | Expr::And(left, _)
        | Expr::Or(left, _) => yq_always_answers(left),
        Expr::Builtin(Builtin::Length | Builtin::Type | Builtin::Tag | Builtin::ToString) => true,
        _ => false,
    }
}

/// `expr` inside its parentheses.
fn unwrap_paren_mut(expr: &mut Expr) -> &mut Expr {
    match expr {
        Expr::Paren(inner) => unwrap_paren_mut(inner),
        other => other,
    }
}

/// Take from a `del` stage the targets that climb `idle_climbs` or fewer parents up from its input
/// (`parent`, `parent | line`), which name nothing it can delete (#9131).
fn yq_drop_idle_climbs(stage: &mut Expr, idle_climbs: usize) {
    if idle_climbs == 0 {
        return;
    }
    if let Expr::Builtin(Builtin::Del(target)) = unwrap_paren_mut(stage) {
        match super::eval::yq_del_targets_not_climbing(target, idle_climbs) {
            Some(rest) => **target = rest,
            None => *stage = Expr::Identity,
        }
    }
}

/// What [`yq_pass_on_through_pipe`] knows of the input of one stage.
#[derive(Clone, Copy, Default)]
struct YqStageInput {
    has_parent: bool,
    /// How many climbs from it name nothing a `del` can delete (#9131), which the place it was read
    /// from does not tell: `parent` of an item of `.a | [.]` is the array, which has `.a`'s parent,
    /// and a node `split_doc` passes on has no parent.
    idle_climbs: usize,
    /// It is an array just built from a node that has a parent.
    new_array: bool,
}

/// [`yq_pass_on_child_self_del`] for the stages of a pipe, those of a pipe in parentheses among
/// them included. Returns what is known of the pipe's results.
fn yq_pass_on_through_pipe(
    stages: &mut super::expr::PipeStages,
    mut input: YqStageInput,
) -> YqStageInput {
    let mut rebuilt: Vec<Expr> = stages.iter().cloned().collect();
    for stage in &mut rebuilt {
        match unwrap_paren_mut(stage) {
            Expr::Pipe(inner) => {
                input = yq_pass_on_through_pipe(inner, input);
                continue;
            }
            Expr::Builtin(Builtin::Map(f)) if input.new_array => yq_drop_idle_climbs(f, 1),
            stage => yq_drop_idle_climbs(stage, input.idle_climbs),
        }
        let now = super::eval::unwrap_paren(stage);
        let new_array = input.has_parent && matches!(now, Expr::Array(_));
        let idle_climbs = match now {
            Expr::Index { .. } | Expr::Iterate if input.new_array => 1,
            Expr::Builtin(Builtin::SplitDoc) => usize::MAX,
            Expr::Identity | Expr::Builtin(Builtin::Del(_) | Builtin::Select(_)) => {
                input.idle_climbs
            }
            _ => 0,
        };
        input = YqStageInput {
            has_parent: yq_pass_on_child_self_del(stage, input.has_parent),
            idle_climbs,
            new_array,
        };
    }
    *stages = rebuilt.into();
    input
}

/// yq: `del(.)` of a node that has a parent passes the node on (#9057, #9058), and yq gives a
/// parent to more than what was navigated to: `.b | . + 1 | del(.)` answers `3`, where an owned
/// value here carries no parent and the `del` dropped it, which with `-i` emptied the file. So
/// each such `del(.)` is replaced by `.` before evaluation.
///
/// Returns whether `expr`'s results have a parent, given whether its input does (`has_parent`).
/// yq's rule, captured against v4.53.3: what a path reaches has one, and most operators copy
/// their left operand's to the value they build (arithmetic, comparisons, `length`, `tostring`,
/// `sort`, ...), while literals, `{...}`, `map`, `keys`, `env` and a string interpolation build
/// a node with none. Anything not listed counts as having none, which leaves
/// its `del(.)` to the evaluators.
///
/// Where the deletion itself shows in the output nothing is rewritten: inside `with`, in a `del`'s
/// own targets, and on the node a `|=` updates (`.a |= del(.)` removes `.a`, while
/// `.a |= (.x | del(.))` sets it to `.x`).
fn yq_pass_on_child_self_del(expr: &mut Expr, has_parent: bool) -> bool {
    let walk = yq_pass_on_child_self_del;
    match expr {
        Expr::Identity | Expr::Slice { .. } | Expr::SliceExpr { .. } | Expr::Not => has_parent,
        Expr::Field(_) | Expr::Index { .. } | Expr::IndexExpr { .. } | Expr::Iterate => true,
        Expr::Format(_) => has_parent,
        Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, has_parent),
        Expr::Pipe(stages) => {
            let input = YqStageInput {
                has_parent,
                ..YqStageInput::default()
            };
            yq_pass_on_through_pipe(stages, input).has_parent
        }
        Expr::Comma(branches) => {
            let mut all = true;
            // Every branch is rewritten, so this must not stop at the first parentless one.
            for branch in branches {
                all &= walk(branch, has_parent);
            }
            all
        }
        // yq gives the array its input's parent only when the input holds a node, which a path
        // that reached nothing does not (`.a | [.]` over a scalar document).
        Expr::Array(inner) => {
            walk(inner, has_parent);
            false
        }
        Expr::Object(entries) => {
            for entry in entries {
                walk(&mut entry.value, has_parent);
            }
            false
        }
        // A left side that reaches nothing leaves the right side's value, which has no parent
        // (`.count + 1` with no `count`), so the left one must be sure to answer.
        Expr::Arithmetic { left, right, .. }
        | Expr::Compare { left, right, .. }
        | Expr::And(left, right)
        | Expr::Or(left, right) => {
            walk(right, has_parent);
            walk(left, has_parent) && yq_always_answers(left)
        }
        // Either side can be the answer.
        Expr::Alternative(left, right) => {
            let left = walk(left, has_parent);
            walk(right, has_parent) && left
        }
        Expr::As { body, .. } => walk(body, has_parent),
        Expr::Assign { value, .. } => {
            walk(value, has_parent);
            has_parent
        }
        // The body's input is the node being updated, so a `del(.)` of it must delete.
        Expr::Update { filter, .. } => {
            walk(filter, false);
            has_parent
        }
        Expr::CompoundAssign { value, .. } | Expr::AlternativeAssign { value, .. } => {
            walk(value, false);
            has_parent
        }
        Expr::MetaAssign { .. } => has_parent,
        Expr::Builtin(Builtin::Del(target))
            if has_parent && matches!(super::eval::unwrap_paren(target), Expr::Identity) =>
        {
            *expr = Expr::Identity;
            true
        }
        // The same of a target beside others (`.q | del(.[1], line)`, #9131): it deletes nothing
        // from the node passed on. `.q` may be missing, and its `null` carries no parent here.
        Expr::Builtin(Builtin::Del(target))
            if has_parent && super::eval::yq_del_names_input(target) =>
        {
            match super::eval::yq_del_targets_beside_input(target) {
                Some(rest) => **target = rest,
                None => *expr = Expr::Identity,
            }
            true
        }
        Expr::Builtin(Builtin::Map(f)) => {
            walk(f, true);
            false
        }
        Expr::Builtin(Builtin::MapValues(f)) => {
            walk(f, false);
            has_parent
        }
        Expr::Builtin(
            Builtin::Del(_)
            | Builtin::Select(_)
            | Builtin::Length
            | Builtin::Has(_)
            | Builtin::Contains(_)
            | Builtin::Type
            | Builtin::Tag
            | Builtin::Kind
            | Builtin::Key
            | Builtin::PathNoArg
            | Builtin::DocumentIndex
            | Builtin::FileIndex
            | Builtin::Filename
            | Builtin::Line
            | Builtin::Column
            | Builtin::Style
            | Builtin::Anchor
            | Builtin::Alias
            | Builtin::LineComment
            | Builtin::HeadComment
            | Builtin::FootComment
            | Builtin::ToString
            | Builtin::ToNumber
            | Builtin::ToJson
            | Builtin::FromJson
            | Builtin::FromYaml
            | Builtin::TextCodec(_)
            | Builtin::Explode
            | Builtin::SortKeys(_)
            | Builtin::Sort
            | Builtin::SortBy(_)
            | Builtin::Reverse
            | Builtin::Unique
            | Builtin::UniqueBy(_)
            | Builtin::Flatten
            | Builtin::FlattenDepth(_)
            | Builtin::ToEntries
            | Builtin::GroupBy(_)
            | Builtin::Min
            | Builtin::Max
            | Builtin::Any
            | Builtin::All
            | Builtin::AnyC(..)
            | Builtin::AllC(..)
            | Builtin::Join(_)
            | Builtin::Split(_)
            | Builtin::Upcase
            | Builtin::Downcase
            | Builtin::Trim
            | Builtin::Sub(..)
            | Builtin::Test(_)
            | Builtin::Match(_)
            | Builtin::Capture(_)
            | Builtin::Pick(_)
            | Builtin::Omit(_)
            | Builtin::FromUnix,
        ) => has_parent,
        _ => false,
    }
}

/// A yq program whose whole filter is an `=` or `|=` over a comma target that mixes value branches
/// with key branches ([`yq_mixed_key_comma`]), as the key rename followed by the value writes:
/// `(V1, V2, (K1 | key), ...) = LITERAL` is `((K1, ...) | key) = LITERAL | V1 = LITERAL | V2 =
/// LITERAL` (#8140). Any other program is returned as it is.
///
/// yq resolves every target before it writes any; renaming first, against the document as it was
/// read, is the same where no key branch's path begins a value branch's, which
/// [`yq_mixed_key_comma`] checks. Each part is the ordinary write of its own target, slices
/// included: a branch through a slice result writes or renames nothing, as yq's copy of that result
/// takes it (#8106). A rename that is not exactly yq's keeps the document as it was
/// ([`Expr::is_split_key_rename`]), so the program answers what the unsplit target answers.
///
/// Only the whole filter is split: there the presentation replay follows the rename and the writes,
/// so the renamed key keeps its comments as in yq. Inside anything else (`. as $d | ...`, `..., .`,
/// `.m | ... | .`, `with`, after `.. | select(..)`, a `def` before it) the replay may not follow the
/// filter, and the renamed key would lose a comment that yq and the unsplit target both keep.
fn yq_split_whole_program(expr: Expr) -> Expr {
    let (path, value, is_update) = match &expr {
        Expr::Assign { path, value } => (path, value, false),
        Expr::Update { path, filter } => (path, filter, true),
        _ => return expr,
    };
    let Some((values, keys)) = yq_mixed_key_comma(path, value) else {
        return expr;
    };
    let value = (**value).clone();
    // A bare comma, even of one branch, marks the rename as this split's
    // (`Expr::is_split_key_rename`): one the document does not allow leaves the document as it
    // was, and the value writes then answer what the target answered before the split. Wrapping
    // all-key commas (`values.is_empty()`) in `Paren` marks `Expr::is_pure_key_comma_rename` so
    // alias/slice-alias key renames still redirect while keeping collision refusal (#8139, #8140).
    let key_pipe = Expr::Pipe(vec![Expr::Comma(keys), Expr::Builtin(Builtin::Key)].into());
    let key_target = if values.is_empty() {
        Expr::Paren(Box::new(key_pipe))
    } else {
        key_pipe
    };
    let mut stages = vec![Expr::MetaAssign {
        target: Box::new(key_target),
        slot: MetaSlot::KeyName,
        value: Box::new(value.clone()),
        is_update,
    }];
    stages.extend(values.into_iter().map(|branch| {
        let path = Box::new(branch);
        if is_update {
            Expr::Update {
                path,
                filter: Box::new(value.clone()),
            }
        } else {
            Expr::Assign {
                path,
                value: Box::new(value.clone()),
            }
        }
    }));
    Expr::pipe(stages)
}

/// One bracket step in a leading dotless traversal after a yq once-stage (`$y[0]`, `$y[-5]`,
/// `$y["b"]`, `$y[$i]`, `$y[0:2][-5]`, `($y.b)[.x]`, `env(X)[0]`, #8933).
enum OnceDotlessStep {
    Static(Expr),
    Iterate,
    Dynamic { key: Expr },
}

/// Decomposed leading dotless-bracket traversal on a yq once-stage (#8933).
struct OnceDotlessSplit {
    non_empty_head: Expr,
    empty_head: Expr,
    needs_first_node: bool,
    consumed: usize,
}

fn yq_dotless_bracket_is_slice(bracket: &Expr) -> bool {
    match bracket {
        Expr::Optional(inner) => yq_dotless_bracket_is_slice(inner),
        other => matches!(other, Expr::Slice { .. }),
    }
}

fn peel_once_dotless_expr(
    expr: &Expr,
    env_args_pseudo: bool,
    steps: &mut Vec<OnceDotlessStep>,
) -> Option<Expr> {
    if let Some(inner) = expr.yq_dotless_index_expr() {
        let (target, key) = match super::eval::unwrap_paren(inner) {
            Expr::IndexExpr { target, key } => (target, key),
            Expr::Optional(opt) => match super::eval::unwrap_paren(opt) {
                Expr::IndexExpr { target, key } => (target, key),
                _ => return None,
            },
            _ => return None,
        };
        let base = peel_once_dotless_expr(target, env_args_pseudo, steps)?;
        steps.push(OnceDotlessStep::Dynamic {
            key: (**key).clone(),
        });
        return Some(base);
    }
    match expr {
        Expr::Var(name) if !(env_args_pseudo && matches!(name.as_str(), "ENV" | "ARGS")) => {
            Some(expr.clone())
        }
        Expr::Builtin(Builtin::EnvObject(_) | Builtin::StrEnv(_)) => Some(expr.clone()),
        Expr::Paren(inner) => {
            let mut inner_steps = Vec::new();
            if let Some(base) = peel_once_dotless_expr(inner, env_args_pseudo, &mut inner_steps) {
                if inner_steps.is_empty() {
                    return Some(expr.clone());
                }
                steps.extend(inner_steps);
                return Some(base);
            }
            // A parenthesised once-headed expression such as `($y.b)` or `($y | .b)` is a valid
            // leaf target for an outer dotless bracket (`($y.b)[.x]`, `($y | .b)[-5]`, #8933).
            if yq_stage_head_once(inner, env_args_pseudo)
                && !yq_once_wrapper_splits(inner, env_args_pseudo)
            {
                return Some(expr.clone());
            }
            None
        }
        Expr::Pipe(stages) if !stages.is_empty() => {
            if !stages[1..]
                .iter()
                .all(|s| s.yq_dotless_bracket().is_some() || yq_bracket_iterates(s))
            {
                return None;
            }
            let base = peel_once_dotless_expr(&stages[0], env_args_pseudo, steps)?;
            for s in &stages[1..] {
                if let Some(bracket) = s.yq_dotless_bracket() {
                    steps.push(OnceDotlessStep::Static(bracket.clone()));
                } else {
                    steps.push(OnceDotlessStep::Iterate);
                }
            }
            Some(base)
        }
        _ => None,
    }
}

fn strip_dotless_markers(expr: &Expr) -> Expr {
    if let Some(bracket) = expr.yq_dotless_bracket() {
        return bracket.clone();
    }
    if let Some(index_expr) = expr.yq_dotless_index_expr() {
        return strip_dotless_markers(index_expr);
    }
    match expr {
        Expr::Paren(inner) => Expr::Paren(Box::new(strip_dotless_markers(inner))),
        Expr::Optional(inner) => Expr::Optional(Box::new(strip_dotless_markers(inner))),
        Expr::IndexExpr { target, key } => Expr::IndexExpr {
            target: Box::new(strip_dotless_markers(target)),
            key: key.clone(),
        },
        Expr::Pipe(stages) => Expr::pipe(stages.iter().map(strip_dotless_markers).collect()),
        other => other.clone(),
    }
}

/// #8933: split a yq once-stage tail whose head is followed by one or more non-slice dotless
/// brackets (`$y[-5]`, `$y[0][0]`, `$y["b"]`, `$y[$i]`, `$y[.k]`, `$y[0:2][-5]`, `($y.b)[.x]`,
/// `env(X)[0]`, `with_dtf("2006"; $y[-5])`) into its non-empty indexed form and its empty-context
/// splatted form.
///
/// Returns `None` when no non-slice dotless bracket is present (bare `$y`, `$y.b`, `$y | .[-5]`,
/// `$y.[$i]`, `$y[1:]`, `$y[]`), keeping the simpler `#6821` rewrite untouched.
fn yq_split_once_dotless_brackets(
    rest: &[Expr],
    env_args_pseudo: bool,
) -> Option<OnceDotlessSplit> {
    let first = rest.first()?;
    if let Expr::Builtin(Builtin::WithDtf(layout, body)) = super::eval::unwrap_paren(first) {
        let mut body_stages = Vec::new();
        yq_splice_stage(body, &mut body_stages);
        let inner = yq_split_once_dotless_brackets(&body_stages, env_args_pseudo)?;
        let wrap = |head: Expr| {
            let mut stages = Vec::with_capacity(body_stages.len() - inner.consumed + 1);
            stages.push(head);
            stages.extend_from_slice(&body_stages[inner.consumed..]);
            Expr::Builtin(Builtin::WithDtf(
                layout.clone(),
                Box::new(Expr::pipe(stages)),
            ))
        };
        let needs_first_node =
            inner.needs_first_node || !super::eval_generic::yq_key_reads_no_input(layout);
        return Some(OnceDotlessSplit {
            non_empty_head: wrap(inner.non_empty_head),
            empty_head: wrap(inner.empty_head),
            needs_first_node,
            consumed: 1,
        });
    }
    let mut steps = Vec::new();
    let base = peel_once_dotless_expr(first, env_args_pseudo, &mut steps)?;
    let mut consumed = 1;
    while let Some(stage) = rest.get(consumed) {
        if let Some(bracket) = stage.yq_dotless_bracket() {
            steps.push(OnceDotlessStep::Static(bracket.clone()));
            consumed += 1;
        } else if yq_bracket_iterates(stage) {
            steps.push(OnceDotlessStep::Iterate);
            consumed += 1;
        } else {
            break;
        }
    }
    let has_non_slice_bracket = steps.iter().any(|step| match step {
        OnceDotlessStep::Static(b) => !yq_dotless_bracket_is_slice(b),
        OnceDotlessStep::Dynamic { .. } => true,
        OnceDotlessStep::Iterate => false,
    });
    if !has_non_slice_bracket {
        return None;
    }
    let needs_first_node = steps.iter().any(|step| match step {
        OnceDotlessStep::Dynamic { key } => !super::eval_generic::yq_key_reads_no_input(key),
        OnceDotlessStep::Static(_) | OnceDotlessStep::Iterate => false,
    });
    let non_empty_stages: Vec<Expr> = rest[..consumed].iter().map(strip_dotless_markers).collect();
    let non_empty_head = Expr::pipe(non_empty_stages);
    let mut empty_stages = Vec::with_capacity(steps.len() + 1);
    empty_stages.push(base);
    for step in steps {
        match step {
            OnceDotlessStep::Static(b) if yq_dotless_bracket_is_slice(&b) => {
                empty_stages.push(b);
            }
            OnceDotlessStep::Static(_)
            | OnceDotlessStep::Iterate
            | OnceDotlessStep::Dynamic { .. } => {
                empty_stages.push(Expr::Iterate.optional());
            }
        }
    }
    let empty_head = Expr::pipe(empty_stages);
    Some(OnceDotlessSplit {
        non_empty_head,
        empty_head,
        needs_first_node,
        consumed,
    })
}

/// #6821: a pipe in yq mode whose stage after the first is a bare `$name`. yq's `GET_VARIABLE`
/// returns the list the variable is stored in, and a pipe evaluates its right side once over the
/// whole list the left side produced, so `$name` after a fan-out answers its value **once**, however
/// many nodes reached it, and even when none did: `.n as $v | .x[] | $v` is one `7`, and so is
/// `.x[] | select(. > 5) | $v`. Every stage after it sees that one node.
///
/// The variable is substituted into the body before the pipe runs, so the stage is a literal by
/// then, and a literal is built once per node (`.x[] | 5` is three `5`s). So the rewrite is made
/// here, where the stage is still a variable: everything before the last such stage becomes a
/// stage that runs it to the end for its errors and answers `null` once
/// (`reduce PREFIX as $_ (null; null)`), and the variable follows. A `reduce` is the stage that
/// ends the path register, which a write through such a pipe needs: `(. as $x | any | $x) = 5` must
/// still refuse, and an `if` that passes `.` on (which keeps the bound node's `line`) leaves the
/// register at the root, so that write would replace the whole document (#3758). A `$name` that is not a stage (`[$v]`, `{"k": $v}`, `. + $v`) is read
/// per node in yq too and is left as it is, as is a pipe's first stage, which has one input.
///
/// `env(NAME)` and `strenv(NAME)` stages take the same rewrite (#7996): yq's `envOperator` returns
/// one node for its whole context, so `.x[] | env(X)` is one value, and `.x[] | select(. > 5) |
/// strenv(X)` too. The context-list walk answers that on the document route already
/// (`yq_stage_built_once`); the rewrite carries it to the owned-value evaluator, which a write's
/// right side takes (`.x = [.x[] | env(X)]` writes `[hi]`). `now` takes it too (#8007): `nowOp`
/// returns one node for its whole context, so `[.x[] | now] | length` is `1`.
///
/// When the once-stage has leading dotless non-slice bracket(s) (`$y[-5]`, `$y[0][0]`, `$y["b"]`,
/// `$y[$i]`, `$y[.k]`, `($y.b)[.x]`, `env(X)[0]`, `with_dtf("2006"; $y[-5])`, #8933), the drain
/// `reduce` records whether `PREFIX` yielded any output (preserving its first node when a dynamic
/// key reads `.`) so an empty prefix splats via `.[]?` without evaluating the bracket key while a
/// non-empty prefix still indexes once.
fn yq_var_stage_once(stages: Vec<Expr>, env_args_pseudo: bool) -> Expr {
    // A nested pipe is the same stages spliced in (`A | (B | $v)` is `A | B | $v`), so the variable
    // is found wherever it stands; a pipe with none is returned as it was parsed.
    if !stages
        .windows(2)
        .any(|pair| super::eval::match_yq_var_stage_once_branch(pair).is_some())
        && !stages
            .iter()
            .any(|stage| has_flat_once_stage(stage, env_args_pseudo))
    {
        return Expr::pipe(stages);
    }
    let mut flat = Vec::with_capacity(stages.len());
    for stage in &stages {
        yq_splice_stage(stage, &mut flat);
    }
    // A prefix that answers one node per input leaves one node for the variable either way, so it
    // is left alone, with the bound node's position and its path context as they were.
    let Some(at) = (1..flat.len()).rev().find(|&i| {
        (yq_stage_head_once(&flat[i], env_args_pseudo)
            || yq_once_wrapper_splits(&flat[i], env_args_pseudo)
            || super::eval::match_yq_var_stage_once_branch(&flat[i..]).is_some())
            && !flat[..i].iter().all(yq_stage_single_valued)
    }) else {
        return Expr::pipe(stages);
    };
    let mut prefix = flat;
    let mut rest = prefix.split_off(at);
    // #8933: an inner once-branch (`map(select(false) | $y[-5])`, `.c[] | (select(false) |
    // $y[-5])`) already wrapped its own prefix in `Reduce(inner_prefix) | If(...)`; splice the
    // outer `prefix` ahead of `inner_prefix` so the whole pipeline is drained once.
    if super::eval::match_yq_var_stage_once_branch(&rest).is_some() {
        if let Expr::Reduce {
            input,
            patterns,
            init,
            update,
        } = super::eval::unwrap_paren(&rest[0]).clone()
        {
            prefix.push(*input);
            let drained_prefix = Box::new(yq_var_stage_once(prefix, env_args_pseudo));
            rest[0] = Expr::Reduce {
                input: drained_prefix,
                patterns,
                init,
                update,
            };
            return Expr::pipe(rest);
        }
    }
    // A `with_dtf` whose once-stage comes after other stages (#8028) is cut there: the stages
    // before it join the prefix, which runs over every node, and the rest is the once-stage.
    if let Some((before, after)) = yq_once_wrapper_split(&rest[0], env_args_pseudo) {
        prefix.push(before);
        rest[0] = after;
    }
    let drained_prefix = Box::new(yq_var_stage_once(prefix, env_args_pseudo));
    // #8933: when the once-stage has leading dotless non-slice bracket(s) (`$y[-5]`, `$y[0][0]`,
    // `$y["b"]`, `$y[$i]`, `$y[.k]`), yq's `TRAVERSE_ARRAY` evaluates the bracket's key collect
    // against the preceding stage's context: if that context is empty, there are zero keys and yq
    // splats `$y` instead of indexing (and ignores out-of-range/invalid keys). Detect whether the
    // prefix yielded any output (preserving its first node when a dynamic key reads `.`) so the
    // non-empty and empty cases each run once.
    if let Some(split) = yq_split_once_dotless_brackets(&rest, env_args_pseudo) {
        let mut out = Vec::with_capacity(rest.len() - split.consumed + 2);
        if split.needs_first_node {
            out.push(Expr::Reduce {
                input: drained_prefix,
                patterns: vec![Pattern::Var("_".to_string())],
                init: Box::new(Expr::Array(Box::new(Expr::Comma(Vec::new())))),
                update: Box::new(Expr::If {
                    cond: Box::new(Expr::Compare {
                        op: CompareOp::Eq,
                        left: Box::new(Expr::Builtin(Builtin::Length)),
                        right: Box::new(Expr::Literal(Literal::Int(0))),
                    }),
                    then_branch: Box::new(Expr::Array(Box::new(Expr::Var("_".to_string())))),
                    else_branch: Box::new(Expr::Identity),
                }),
            });
            out.push(Expr::If {
                cond: Box::new(Expr::Compare {
                    op: CompareOp::Gt,
                    left: Box::new(Expr::Builtin(Builtin::Length)),
                    right: Box::new(Expr::Literal(Literal::Int(0))),
                }),
                then_branch: Box::new(Expr::pipe(vec![
                    Expr::Index { idx: 0, key: None },
                    split.non_empty_head,
                ])),
                else_branch: Box::new(split.empty_head),
            });
        } else {
            out.push(Expr::Reduce {
                input: drained_prefix,
                patterns: vec![Pattern::Var("_".to_string())],
                init: Box::new(Expr::Literal(Literal::Bool(false))),
                update: Box::new(Expr::Literal(Literal::Bool(true))),
            });
            out.push(Expr::If {
                cond: Box::new(Expr::Identity),
                then_branch: Box::new(split.non_empty_head),
                else_branch: Box::new(split.empty_head),
            });
        }
        out.extend_from_slice(&rest[split.consumed..]);
        return Expr::pipe(out);
    }
    let mut i = 1;
    while i < rest.len() && rest[i].yq_dotless_bracket().is_some() {
        rest[i] = strip_dotless_markers(&rest[i]);
        i += 1;
    }
    let mut out = Vec::with_capacity(rest.len() + 1);
    out.push(Expr::Reduce {
        input: drained_prefix,
        patterns: vec![Pattern::Var("_".to_string())],
        init: Box::new(Expr::Literal(Literal::Null)),
        update: Box::new(Expr::Literal(Literal::Null)),
    });
    out.extend(rest);
    Expr::pipe(out)
}

/// #6770: yq's `map(f)` splats its node and runs `f` once over the whole list of members
/// (`mapOperator`, `GetMatchingNodes(splatted, RHS)`), so a union in `f` runs each branch over every
/// member before the next: `map(.a, .b)` is every `.a`, then every `.b`. An empty `{}` stage in `f`
/// is built once, not per member (#6801: `.x | map({})` is `[{}]`), as are `env(X)` and `strenv(X)` (#7996:
/// `map(env(X))` is `[hi]`), `now` (#8007), a bare `$name` stage (#6821: `.n as $v | .x | map($v)` is `[7]`) and a `with_dtf` over any of them (#8028). That is the walk
/// `[.[] | f]` already takes (the context-list model, `eval_yq_context_pipe`), so a union-bodied
/// (or empty-`{}`-bodied) `map` over a sequence or a mapping with members is written
/// `(if has-members then [.[] | f] else . end) | map(.)`.
///
/// The trailing `map(.)` is what keeps everything else as it was. It makes the result a node of its
/// own with no path, as `map`'s is (`del(.a | map(., 0))` deletes nothing in yq, where the bare
/// collection is `.a`'s own position), and it answers a scalar (itself, `f` never runs), `null` (`[]`)
/// and an empty mapping (itself, #5918) exactly as the arm did, whatever `f` is. `f` appears once,
/// so a nest of such maps stays linear. The CLI reads the shape back ([`is_yq_map_over_the_list`])
/// to print the result in the style of the node it maps, as a plain `map`'s is (#8100).
fn yq_map_union_body_over_the_list(
    call: Expr,
    var_stage_once: bool,
    env_args_pseudo: bool,
    next_var: &mut usize,
) -> Expr {
    let Expr::Builtin(Builtin::Map(body)) = &call else {
        return call;
    };
    let has_list_key = yq_stage_has_list_key(body);
    let owned_by_the_list = has_flat_union(body)
        || yq_has_flat_built_once_stage(body)
        || super::eval_generic::yq_has_flat_bare_object(body)
        || has_flat_reemit_stage(body)
        || (var_stage_once && has_flat_once_stage(body, env_args_pseudo))
        || has_list_key;
    if !owned_by_the_list {
        return call;
    }
    let container = yq_map_has_members();
    // A body that is a pipe is spliced flat: the stages of `[.[] | (a | b)]` and `[.[] | a | b]` are
    // one evaluation in yq, and the walk and the empty-list rule (#6943) read the flat stages.
    let mut stages = vec![Expr::Iterate];
    let unwrapped = super::eval::unwrap_paren(body);
    match unwrapped {
        Expr::Pipe(inner) if !unwrapped.is_yq_dotless_sentinel() => {
            stages.extend(inner.iter().cloned());
        }
        _ => stages.push((**body).clone()),
    }
    let mut contexts = Vec::new();
    yq_first_node_pipe(
        &mut stages,
        &mut contexts,
        next_var,
        env_args_pseudo,
        var_stage_once,
    );
    let mut inner = if var_stage_once {
        yq_var_stage_once(stages, env_args_pseudo)
    } else {
        Expr::pipe(stages)
    };
    for (var, first) in contexts.into_iter().rev() {
        inner = Expr::As {
            expr: Box::new(first),
            var,
            body: Box::new(inner),
        };
    }
    let over_the_list = Expr::array(inner);
    Expr::pipe(vec![
        Expr::If {
            cond: Box::new(container),
            then_branch: Box::new(over_the_list),
            else_branch: Box::new(Expr::Identity),
        },
        Expr::Builtin(Builtin::Map(Box::new(Expr::Identity))),
    ])
}

/// The condition of [`yq_map_union_body_over_the_list`]'s rewrite: whether the node has members to
/// walk, a sequence or a mapping with entries. A scalar, `null`, an empty sequence and an empty
/// mapping (or one whose only entry is a `<<` of an empty anchor) have none, and the trailing
/// `map(.)` answers each as the arm always did. This reads no node property (`kind`, `tag`), which
/// would make a write target that holds the call resolve through the node's own position.
fn yq_map_has_members() -> Expr {
    Expr::Compare {
        op: CompareOp::Gt,
        left: Box::new(Expr::pipe(vec![
            Expr::array(Expr::Iterate),
            Expr::Builtin(Builtin::Length),
        ])),
        right: Box::new(Expr::Literal(Literal::Int(0))),
    }
}

/// Whether `head | last`, two adjacent stages of a pipe, are a yq-mode `map(f)` answered over the
/// list of members (#8100).
///
/// That `map` is parsed as `(if has-members then [.[] | f] else . end) | map(.)` when its body is
/// a union or a stage built once. The CLI gives its result the style of the node it maps, as it
/// gives a plain `map`'s, which yq's `map` copies from its input. `if` is not part of yq's syntax,
/// so outside `--jq-extensions` only that rewrite builds this shape.
pub fn is_yq_map_over_the_list(head: &Expr, last: &Expr) -> bool {
    let Expr::Builtin(Builtin::Map(map_body)) = last else {
        return false;
    };
    let Expr::If {
        cond,
        then_branch,
        else_branch,
    } = head
    else {
        return false;
    };
    matches!(**map_body, Expr::Identity)
        && matches!(**else_branch, Expr::Identity)
        && matches!(**then_branch, Expr::Array(_))
        && **cond == yq_map_has_members()
}

/// The variable that holds the stage's input while a rebound write's right side is evaluated
/// against it (#2643). Not a name the parser produces (`$` followed by an identifier), like
/// [`JOIN_IDX_VAR`] and [`VALUE_ARG_VAR`], so it never collides with a user variable; a nest of
/// such rebinds shadows it lexically, innermost first.
pub(crate) const VAR_WRITE_INPUT: &str = "#in";

/// The path of a var-rooted write target, after the variable: `$y.b` is `.b`, `$y[0].c` is
/// `[0].c`, a bare `$y` is `.`, and a comma of such paths (`$y.a, $y.b`) is a comma of their
/// tails. `None` when any part is not rooted at `$var`.
fn var_write_tail(path: &Expr, var: &str) -> Option<Expr> {
    match path {
        Expr::Paren(inner) => var_write_tail(inner, var),
        Expr::Var(name) if name == var => Some(Expr::Identity),
        Expr::Comma(items) => items
            .iter()
            .map(|item| var_write_tail(item, var))
            .collect::<Option<Vec<_>>>()
            .map(Expr::Comma),
        Expr::Pipe(stages) if stages.len() > 1 => {
            let mut head = &stages[0];
            while let Expr::Paren(inner) = head {
                head = inner;
            }
            match head {
                Expr::Var(name) if name == var => Some(Expr::pipe(stages[1..].to_vec())),
                Expr::Pipe(_) => {
                    let head_tail = var_write_tail(head, var)?;
                    let mut combined = Vec::new();
                    if !matches!(head_tail, Expr::Identity) {
                        combined.push(head_tail);
                    }
                    combined.extend(stages[1..].iter().cloned());
                    Some(Expr::pipe(combined))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Whether a `del($v<tail>)` tail steps directly into `$v`'s own children without climbing back
/// out via `parent`, so yq mutates `$v`'s copy and leaves the document alone (#2643, #8454).
/// A bare `$v`, a slice (`$v[1:]`, `$v[$i:]`), a `CreateReplacement` stage (`$v | length`), or
/// a chain climbing back via `parent` keeps `$v`'s live slot in the document (or creates a
/// temporary copy off it) and is left to runtime `del()` resolution instead of rebinding `$v`.
fn del_tail_targets_var_copy(tail: &Expr) -> bool {
    fn steps_into_child(expr: &Expr) -> bool {
        match expr {
            Expr::Paren(inner) | Expr::Optional(inner) => steps_into_child(inner),
            Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => true,
            Expr::IndexExpr { target, .. } => {
                let mut head = target.as_ref();
                while let Expr::Paren(inner) = head {
                    head = inner;
                }
                matches!(head, Expr::Identity) || steps_into_child(head)
            }
            Expr::Pipe(stages) => {
                for stage in stages {
                    let mut s = stage;
                    while let Expr::Paren(inner) = s {
                        s = inner;
                    }
                    if matches!(s, Expr::Identity | Expr::Builtin(Builtin::Select(_))) {
                        continue;
                    }
                    return steps_into_child(s);
                }
                false
            }
            Expr::Comma(items) => !items.is_empty() && items.iter().all(steps_into_child),
            _ => false,
        }
    }
    fn climbs_out_via_parent(expr: &Expr) -> bool {
        use super::walk::{search_subexpr, Visit};
        fn has_parent_or_call(e: &Expr) -> bool {
            matches!(
                e,
                Expr::Builtin(Builtin::Parent | Builtin::ParentN(_) | Builtin::EvalExpr(..))
                    | Expr::FuncCall { .. }
            )
        }
        search_subexpr(expr, &mut |e| match e {
            // In yq mode `first(f)` desugars to `first(.[]? | select(f))`, so inspect inside
            // `FirstExpr` without skipping its synthetic `select(...)` (#8962).
            Expr::FirstExpr(inner) => {
                if any_subexpr(inner, &mut has_parent_or_call) {
                    Visit::Found
                } else {
                    Visit::Skip
                }
            }
            // Standalone `select(...)` predicates inspect `$v`'s copy without changing the
            // deletion target (`del($v[] | select(parent | length == 4)) | $v`, #8454).
            Expr::Builtin(Builtin::Select(_)) => Visit::Skip,
            other if has_parent_or_call(other) => Visit::Found,
            _ => Visit::Descend,
        })
    }
    steps_into_child(tail) && !climbs_out_via_parent(tail)
}

/// A write through a variable, apart from its path (#2643).
enum VarWrite {
    Assign(Expr),
    Compound(AssignOp, Expr),
    Alternative(Expr),
    Update(Expr),
    Delete,
}

/// Whether a variable-write target tail may reach `parent` / `parent(n)` (directly, via
/// `eval(...)`, or through a `def` call) (#8951). Rewriting such a write onto the detached copy
/// of `$v` would evaluate `parent` with `$v` as the root and silently drop the write instead of
/// letting runtime path resolution refuse loudly.
fn var_write_tail_may_climb_parent(tail: &Expr) -> bool {
    any_subexpr(tail, &mut |e| {
        matches!(
            e,
            Expr::Builtin(Builtin::Parent | Builtin::ParentN(_) | Builtin::EvalExpr(..))
                | Expr::FuncCall { .. }
        )
    })
}

impl VarWrite {
    /// The write stage that is a var-rooted write, and its path after the variable. A bare
    /// `del($y)` or `del($y | length)` / `del($y[1:])` is not one: yq deletes the node `$y` was
    /// bound to from its live parent (or a detached slice child without mutating `$y`), which is
    /// not a write to the copy and keeps its own rule (#8454).
    fn of(stage: &Expr, var: &str) -> Option<(Expr, Self)> {
        let mut stage = stage;
        while let Expr::Paren(inner) = stage {
            stage = inner;
        }
        let (tail, write) = match stage {
            Expr::Assign { path, value } => {
                (var_write_tail(path, var)?, Self::Assign((**value).clone()))
            }
            Expr::CompoundAssign { op, path, value } => (
                var_write_tail(path, var)?,
                Self::Compound(*op, (**value).clone()),
            ),
            Expr::AlternativeAssign { path, value } => (
                var_write_tail(path, var)?,
                Self::Alternative((**value).clone()),
            ),
            Expr::Update { path, filter } => {
                (var_write_tail(path, var)?, Self::Update((**filter).clone()))
            }
            Expr::Builtin(Builtin::Del(path)) => match var_write_tail(path, var)? {
                tail if del_tail_targets_var_copy(&tail) => return Some((tail, Self::Delete)),
                _ => return None,
            },
            _ => return None,
        };
        (!var_write_tail_may_climb_parent(&tail)).then_some((tail, write))
    }

    /// Whether the right side is read against the stage's input, and so needs [`VAR_WRITE_INPUT`].
    /// `|=` and `del` read nothing from it: the filter runs on the value at the path.
    fn reads_input(&self) -> bool {
        matches!(
            self,
            Self::Assign(_) | Self::Compound(..) | Self::Alternative(_)
        )
    }

    /// The write over the copy: the same operator on `tail`, its right side read from the input.
    fn over(self, tail: Expr) -> Expr {
        let path = Box::new(tail);
        let from_input = |value: Expr| {
            Box::new(Expr::pipe(alloc::vec![
                Expr::Var(VAR_WRITE_INPUT.to_string()),
                value,
            ]))
        };
        match self {
            Self::Assign(value) => Expr::Assign {
                path,
                value: from_input(value),
            },
            Self::Compound(op, value) => Expr::CompoundAssign {
                op,
                path,
                value: from_input(value),
            },
            Self::Alternative(value) => Expr::AlternativeAssign {
                path,
                value: from_input(value),
            },
            Self::Update(filter) => Expr::Update {
                path,
                filter: Box::new(filter),
            },
            Self::Delete => Expr::Builtin(Builtin::Del(path)),
        }
    }
}

/// Splice nested pipes (and parenthesised ones) into one stage list. `(A | B) | C` and
/// `A | B | C` are the same evaluation, so a var-rooted write inside `(.c | $y.b = 9)` is seen as
/// the stage it is.
fn flatten_var_write_stages(stages: &[Expr], out: &mut Vec<Expr>) {
    for stage in stages {
        let mut inner = stage;
        while let Expr::Paren(next) = inner {
            inner = next;
        }
        match inner {
            Expr::Pipe(nested) if !inner.is_yq_dotless_sentinel() => {
                flatten_var_write_stages(nested, out);
            }
            _ => out.push(stage.clone()),
        }
    }
}

/// #2643: yq's `X as $y` stores a *copy* of the node (`variableLoopSingleChild`,
/// `candidate.Copy()`), so a write through `$y` -- `$y.b = 5`, `$y[0] |= f`, `$y.b += 1`,
/// `del($y.b)` -- changes the copy and leaves the document alone; every later read of `$y` sees the
/// change, and the write stage itself answers its input. `X as $y | $y.b = 5 | $y` is `{"b":5}`
/// and `X as $y | $y.b = 5` is the document unchanged.
///
/// The value evaluators resolve a write's path against the document, so a path rooted at a
/// variable is refused as an invalid path expression (jq's rule), or, for an identity-bound `$y`,
/// writes the document. This rewrites the first var-rooted write stage of the body into the
/// rebinding it means, which the ordinary substitution then carries to every later `$y`:
///
/// - `PRE | $y<p> |= f | REST` is `PRE | (($y | <p> |= f) as $y | REST)`
/// - `PRE | $y<p> = v | REST` is `PRE | (. as $in | ($y | <p> = ($in | v)) as $y | REST)`, since
///   yq evaluates `v` against the stage's input and not against `$y`; `op=` and `//=` the same
/// - `PRE | del($y<p>) | REST` is `PRE | (($y | del(<p>)) as $y | REST)`
///
/// An empty `REST` is `.`, so the stage answers its input; a later var-rooted write in `REST` is
/// rewritten the same way, and so is one inside the body of a nested `as` of another variable
/// (`.a as $x | .c as $y | $x.k = 5`), whose body is the rest of the pipe. Only stages of the
/// body's pipe, and of the pipes nested in it, are seen: a write inside a construction, a branch or
/// a path position (`(.a as $y | $y.b) = 5`) keeps its old answer.
fn yq_var_write_rebind(var: &str, body: Expr) -> Expr {
    let stages: Vec<Expr> = match &body {
        Expr::Pipe(stages) if !body.is_yq_dotless_sentinel() => stages.to_vec(),
        other => alloc::vec![other.clone()],
    };
    rebind_var_writes(var, &stages).unwrap_or(body)
}

/// `None` when no stage writes through `$var`, so the caller keeps the body as it was written.
fn rebind_var_writes(var: &str, stages: &[Expr]) -> Option<Expr> {
    let mut flat: Vec<Expr> = Vec::new();
    flatten_var_write_stages(stages, &mut flat);
    for at in 0..flat.len() {
        let stage = flat[at].clone();
        if let Some((tail, write)) = VarWrite::of(&stage, var) {
            let rest = flat.split_off(at + 1);
            flat.truncate(at);
            let rest = if rest.is_empty() {
                Expr::Identity
            } else {
                rebind_var_writes(var, &rest).unwrap_or_else(|| Expr::pipe(rest))
            };
            let needs_input = write.reads_input();
            let rebound = Expr::As {
                expr: Box::new(Expr::pipe(alloc::vec![
                    Expr::Var(var.to_string()),
                    write.over(tail),
                ])),
                var: var.to_string(),
                body: Box::new(rest),
            };
            flat.push(if needs_input {
                Expr::As {
                    expr: Box::new(Expr::Identity),
                    var: VAR_WRITE_INPUT.to_string(),
                    body: Box::new(rebound),
                }
            } else {
                rebound
            });
            return Some(Expr::pipe(flat));
        }
        // A nested binder of another variable owns the rest of the pipe as its body.
        if let Expr::As {
            expr,
            var: inner,
            body,
        } = &stage
        {
            if inner != var {
                let inner_stages: Vec<Expr> = match body.as_ref() {
                    Expr::Pipe(stages) if !body.is_yq_dotless_sentinel() => stages.to_vec(),
                    other => alloc::vec![other.clone()],
                };
                if let Some(rewritten) = rebind_var_writes(var, &inner_stages) {
                    flat.truncate(at);
                    flat.push(Expr::As {
                        expr: expr.clone(),
                        var: inner.clone(),
                        body: Box::new(rewritten),
                    });
                    return Some(Expr::pipe(flat));
                }
            }
        }
    }
    None
}

/// `B(K)` as jq runs it, `K as $v | B($v)`, when `K` holds a `?//` bind (#3487).
///
/// jq evaluates a builtin's argument as a backtracking sub-expression, so a failure raised
/// after the call -- by the builtin itself, by the rest of the pipe, or a consumer's stop
/// (jq retries a `?//` past `first`'s `break`) -- backtracks into the argument's remaining
/// alternatives. The evaluators run such a builtin's argument to completion before the
/// builtin acts, so none of that reached the bind. Binding the value first makes the
/// builtin's call an ordinary `as` body, which already drives its source through a live
/// sink on every route. An argument with no `?//` is left alone: one load answers that for a
/// program that never parsed one ([`contains_retrying_pattern_bind`]).
fn bind_retrying_value_arg(builtin: Builtin) -> Expr {
    let Some(arg) = builtin
        .value_arg()
        .filter(|arg| contains_retrying_pattern_bind(arg))
    else {
        return Expr::Builtin(builtin);
    };
    let source = arg.clone();
    let bound = builtin
        .with_value_arg(Expr::Var(VALUE_ARG_VAR.to_string()))
        .expect("a builtin with a value argument can take another");
    Expr::As {
        expr: Box::new(source),
        var: VALUE_ARG_VAR.to_string(),
        body: Box::new(Expr::Builtin(bound)),
    }
}

/// The variables [`bind_value_args`] binds a builtin's arguments to, in binding order. The first
/// is [`VALUE_ARG_VAR`], so a one-argument builtin is bound exactly as
/// [`bind_retrying_value_arg`] binds it; none is spellable in source.
const VALUE_ARG_VARS: [&str; 3] = [VALUE_ARG_VAR, "%arg1", "%arg2"];

/// Whether `var` is one [`bind_value_args`] binds: the resolver checks such a binding as the call
/// it was parsed from (#7474).
pub(crate) fn is_value_arg_var(var: &str) -> bool {
    VALUE_ARG_VARS.contains(&var)
}

/// The call [`bind_value_args`] parsed `expr` from, with every bound source back in its slot, or
/// `None` when `expr` is not such a binding. For a static judgment made on the call's shape as
/// written (`eval::transparent_outputs`), which the bindings would otherwise move it off.
pub(crate) fn unbound_value_args_call(expr: &Expr) -> Option<Expr> {
    let mut sources: Vec<(&str, &Expr)> = Vec::new();
    let mut node = expr;
    while let Expr::As {
        expr: source,
        var,
        body,
    } = node
    {
        if !is_value_arg_var(var) {
            break;
        }
        sources.push((var.as_str(), source.as_ref()));
        node = body;
    }
    let (false, Expr::Builtin(builtin)) = (sources.is_empty(), node) else {
        return None;
    };
    let mut builtin = builtin.clone();
    for slot in builtin.value_args_mut() {
        let bound = match &*slot {
            Expr::Var(name) => sources.iter().find(|(var, _)| var == name),
            _ => None,
        };
        if let Some(&(_, source)) = bound {
            *slot = source.clone();
        }
    }
    Some(Expr::Builtin(builtin))
}

/// `B(G)` as jq runs it, `G as $v | B($v)`, in jq mode, when an argument jq binds per value
/// can yield more than one value or holds a `?//` bind (#7474, #3487).
///
/// The evaluators run a builtin's argument to the end and then call the builtin once per value,
/// collecting every output before the first reaches a consumer: `first(ltrimstr(repeat("x")))`
/// never returned and `first(ltrimstr(inputs | tostring))` read every input. An `as` binding
/// already drives its source through a live sink on every route, so binding the value first
/// makes each call's output reach the consumer before the argument's next value is pulled, and
/// a consumer's stop, or an error the call raises, ends the argument generator where jq does.
///
/// The arguments are bound in jq's own nesting order ([`Builtin::value_args_mut`]), from the
/// outermost down to the innermost one that needs it; an argument inside that stays in place,
/// where the builtin already evaluates it once per combination of the bound ones. A call whose
/// arguments each yield at most one value (`ltrimstr("x")`, `getpath(["a", $k])`, nearly every
/// call) is left as written, so it costs nothing at run time. yq mode keeps
/// [`bind_retrying_value_arg`]: real yq takes the first value of most of these arguments, or
/// refuses a second one, rather than fanning out.
fn bind_value_args(builtin: Builtin) -> Expr {
    let mut builtin = match retry_collected_arg(builtin) {
        Ok(retried) => return retried,
        Err(builtin) => builtin,
    };
    let mut slots = builtin.value_args_mut();
    let Some(innermost) = slots
        .iter()
        .rposition(|arg| !binds_at_most_one_value(arg) || contains_retrying_pattern_bind(arg))
    else {
        return Expr::Builtin(builtin);
    };
    slots.truncate(innermost + 1);
    let sources: Vec<(&str, Expr)> = slots
        .into_iter()
        .zip(VALUE_ARG_VARS)
        .map(|(slot, var)| (var, core::mem::replace(slot, Expr::Var(var.to_string()))))
        .collect();
    sources
        .into_iter()
        .rev()
        .fold(Expr::Builtin(builtin), |body, (var, source)| Expr::As {
            expr: Box::new(source),
            var: var.to_string(),
            body: Box::new(body),
        })
}

/// The variables [`retry_collected_arg`] binds. They are not [`VALUE_ARG_VARS`]: the argument it
/// rewrites reads them, so the resolver checks these bindings as the ordinary `as` they are, not as
/// the call they came from.
const COLLECTED_RE_VAR: &str = "%re";
const COLLECTED_ARG_VAR: &str = "%collected";
const COLLECTED_VALUES_VAR: &str = "%collected_values";
const IN_INPUT_VAR: &str = "%in";

/// A `?//` bind in an argument jq reads *inside an array it collects* (#7558): `split`'s and
/// `splits`' flags (`def splits($re; flags): . as $s | [match($re; "g" + flags) | ...] | ...`) and
/// `combinations`' count (`def combinations(n): . as $dot | [range(n) | $dot] | combinations;`).
///
/// A failure the collected expression raises after one of the argument's values (`"g" + 1`, a
/// regex refusal, `range("x")`) backtracks into the argument's next alternative. The argument
/// cannot be bound ahead of the call the way [`bind_value_args`] binds the others, because every
/// value it yields lands in the one array: `split("a"; ("", "i"))` is one split by both, not two.
/// So its values are collected first, with the step that can fail run right after each one,
/// where a failure retries the bind, and the call then reads the values that survived:
/// `[F as $f | (match($re; "g" + $f) | empty), $f] as $fs | splits($re; $fs[])`, and
/// `[N as $n | range($n; $n), $n] as $ns | combinations($ns[])` (`range(x; x)` yields nothing
/// for a number and refuses anything else with `range(n)`'s own sentence). The builtin's own
/// evaluation of the argument cannot retry a bind, which is why the values reach it settled.
/// `split`'s and `splits`' `$re` is bound first, as jq binds it, so the check matches with the
/// pattern the call uses.
///
/// `in(xs)` is the third shape: `def in(xs): . as $x | xs | has($x);` binds its input before
/// `xs` runs, so binding `xs` first would put the argument's errors ahead of the input's own
/// (#2202). An argument that holds a `?//` is spelled out as that definition instead, where a
/// refusal of `has` retries the bind as any later pipe stage does. Any other argument keeps the
/// call, which the resolver reports compile errors for as jq does (a closure operand).
/// `Err` hands back a builtin with none of these arguments.
fn retry_collected_arg(builtin: Builtin) -> Result<Expr, Builtin> {
    let var = |name: &str| Expr::Var(name.to_string());
    // `[source as $c | check, $c] as $cs`, then `body` reading `$cs[]` in the argument's slot.
    let settled = |source: Box<Expr>, check: Expr, body: &dyn Fn(Box<Expr>) -> Expr| Expr::As {
        expr: Box::new(Expr::Array(Box::new(Expr::As {
            expr: source,
            var: COLLECTED_ARG_VAR.to_string(),
            body: Box::new(Expr::Comma(vec![check, var(COLLECTED_ARG_VAR)])),
        }))),
        var: COLLECTED_VALUES_VAR.to_string(),
        body: Box::new(body(Box::new(Expr::pipe(vec![
            var(COLLECTED_VALUES_VAR),
            Expr::Iterate,
        ])))),
    };
    let split_regex = matches!(builtin, Builtin::SplitRegex(..));
    match builtin {
        Builtin::SplitsFlags(re, flags) | Builtin::SplitRegex(re, flags)
            if contains_retrying_pattern_bind(&flags) =>
        {
            let matched = Builtin::MatchFlags(
                Box::new(var(COLLECTED_RE_VAR)),
                Box::new(Expr::arithmetic(
                    ArithOp::Add,
                    Expr::Literal(Literal::String("g".into())),
                    var(COLLECTED_ARG_VAR),
                )),
            );
            let check = Expr::pipe(vec![Expr::Builtin(matched), Expr::Builtin(Builtin::Empty)]);
            let call = settled(flags, check, &|flags| {
                let re = Box::new(var(COLLECTED_RE_VAR));
                Expr::Builtin(if split_regex {
                    Builtin::SplitRegex(re, flags)
                } else {
                    Builtin::SplitsFlags(re, flags)
                })
            });
            Ok(Expr::As {
                expr: re,
                var: COLLECTED_RE_VAR.to_string(),
                body: Box::new(call),
            })
        }
        Builtin::In(xs) if contains_retrying_pattern_bind(&xs) => Ok(Expr::As {
            expr: Box::new(Expr::Identity),
            var: IN_INPUT_VAR.to_string(),
            body: Box::new(Expr::pipe(vec![
                *xs,
                Expr::Builtin(Builtin::Has(Box::new(var(IN_INPUT_VAR)))),
            ])),
        }),
        // #7602: `map(f)`, `with_entries(f)` and `walk(f)` are spelled out as jq defines them when
        // `f` holds a `?//` ([`jq_defined_call`]). Each element's `f` then runs as a stage of a
        // pipe, where a failure raised after the bind's value (`map(startswith([1, "x"] as [$a]
        // ?// [$b, $a] | $a))`, a builtin refusing the first alternative) retries the bind, as in
        // jq; the builtins' own element walks run `f` where it cannot.
        Builtin::Map(f) if contains_retrying_pattern_bind(&f) => {
            Ok(jq_defined_call(MAP_DEF, collected_map(closure_call()), *f))
        }
        Builtin::WithEntries(f) if contains_retrying_pattern_bind(&f) => {
            let body = Expr::pipe(vec![
                Expr::Builtin(Builtin::ToEntries),
                collected_map(closure_call()),
                Expr::Builtin(Builtin::FromEntries),
            ]);
            Ok(jq_defined_call(WITH_ENTRIES_DEF, body, *f))
        }
        Builtin::Walk(f) if contains_retrying_pattern_bind(&f) => {
            Ok(jq_defined_call(WALK_DEF, walk_body(), *f))
        }
        Builtin::CombinationsN(count) if contains_retrying_pattern_bind(&count) => {
            let check = Expr::Range {
                from: Box::new(var(COLLECTED_ARG_VAR)),
                to: Some(Box::new(var(COLLECTED_ARG_VAR))),
                step: None,
            };
            Ok(settled(count, check, &|count| {
                Expr::Builtin(Builtin::CombinationsN(count))
            }))
        }
        other => Err(other),
    }
}

/// The names of the `def`s [`jq_defined_call`] spells `map`, `with_entries` and `walk` with, and
/// of their closure parameter and `walk`'s inner `w`: none is spellable in source.
const MAP_DEF: &str = "%map";
const WITH_ENTRIES_DEF: &str = "%with_entries";
const WALK_DEF: &str = "%walk";
const WALK_INNER_DEF: &str = "%w";
const CLOSURE_PARAM: &str = "%f";

/// A call of the parameterless `def` or closure parameter `name`.
fn bare_call(name: &str) -> Expr {
    Expr::FuncCall {
        name: name.to_string(),
        args: Vec::new(),
        builtin_fallback: None,
    }
}

/// A call of [`CLOSURE_PARAM`].
fn closure_call() -> Expr {
    bare_call(CLOSURE_PARAM)
}

/// `def <name>(f): <body>; <name>(<arg>)`: a builtin spelled out as jq's own `def` of it
/// ([`retry_collected_arg`], #7602), `f` a closure parameter as in jq, so `arg` is a closure of the
/// block the call is in (#3391): its compile errors hide under that block's, as jq's do.
fn jq_defined_call(name: &str, body: Expr, arg: Expr) -> Expr {
    Expr::FuncDef {
        name: name.to_string(),
        params: vec![Param::Bare(CLOSURE_PARAM.to_string())],
        body: Box::new(body),
        then: Box::new(Expr::FuncCall {
            name: name.to_string(),
            args: vec![arg],
            builtin_fallback: None,
        }),
        bound: FuncDefBound::default(),
    }
}

/// `map(f)` as jq defines it, `[.[] | f]` ([`retry_collected_arg`], #7602).
fn collected_map(f: Expr) -> Expr {
    Expr::Array(Box::new(Expr::pipe(vec![Expr::Iterate, f])))
}

/// The body of jq 1.7.1's `def walk(f)` ([`retry_collected_arg`], #7602): `def w: if type ==
/// "object" then map_values(w) elif type == "array" then map(w) else . end | f; w`, with `map(w)` as
/// `[.[] | w]`.
fn walk_body() -> Expr {
    let is_type = |name: &str| Expr::Compare {
        op: CompareOp::Eq,
        left: Box::new(Expr::Builtin(Builtin::Type)),
        right: Box::new(Expr::Literal(Literal::String(name.into()))),
    };
    let children = Expr::If {
        cond: Box::new(is_type("object")),
        then_branch: Box::new(Expr::Builtin(Builtin::MapValues(Box::new(bare_call(
            WALK_INNER_DEF,
        ))))),
        else_branch: Box::new(Expr::If {
            cond: Box::new(is_type("array")),
            then_branch: Box::new(collected_map(bare_call(WALK_INNER_DEF))),
            else_branch: Box::new(Expr::Identity),
        }),
    };
    Expr::FuncDef {
        name: WALK_INNER_DEF.to_string(),
        params: Vec::new(),
        body: Box::new(Expr::pipe(vec![children, closure_call()])),
        then: Box::new(bare_call(WALK_INNER_DEF)),
        bound: FuncDefBound::default(),
    }
}

/// Which call a [`retry_collected_arg`] shape was parsed from.
#[derive(Clone, Copy)]
enum CollectedCall {
    In,
    Split,
    Splits,
    Combinations,
}

/// Whether `var` is the outermost binding of a [`retry_collected_arg`] shape, which the resolver
/// checks as the call it was parsed from (#7558).
pub(crate) fn is_collected_arg_var(var: &str) -> bool {
    var == COLLECTED_RE_VAR || var == COLLECTED_VALUES_VAR || var == IN_INPUT_VAR
}

/// The program's own operands in a [`retry_collected_arg`] shape, in the call's operand order,
/// or `None` when `expr` is not one.
fn collected_arg_operands_mut(expr: &mut Expr) -> Option<(CollectedCall, Vec<&mut Expr>)> {
    // `[source as $c | check, $c] as $cs | body`: the source, and the body.
    fn settled(expr: &mut Expr) -> Option<(&mut Expr, &mut Expr)> {
        let Expr::As { expr, var, body } = expr else {
            return None;
        };
        let Expr::Array(inner) = expr.as_mut() else {
            return None;
        };
        let Expr::As { expr: source, .. } = inner.as_mut() else {
            return None;
        };
        (var == COLLECTED_VALUES_VAR).then_some((source.as_mut(), body.as_mut()))
    }
    let Expr::As { expr, var, body } = expr else {
        return None;
    };
    match var.as_str() {
        IN_INPUT_VAR => match body.as_mut() {
            Expr::Pipe(stages) => Some((CollectedCall::In, stages.iter_mut().take(1).collect())),
            _ => None,
        },
        COLLECTED_RE_VAR => {
            let (flags, call) = settled(body)?;
            let kind = match call {
                Expr::Builtin(Builtin::SplitRegex(..)) => CollectedCall::Split,
                Expr::Builtin(Builtin::SplitsFlags(..)) => CollectedCall::Splits,
                _ => return None,
            };
            Some((kind, alloc::vec![expr.as_mut(), flags]))
        }
        COLLECTED_VALUES_VAR => {
            let Expr::Array(inner) = expr.as_mut() else {
                return None;
            };
            let Expr::As { expr: count, .. } = inner.as_mut() else {
                return None;
            };
            matches!(body.as_ref(), Expr::Builtin(Builtin::CombinationsN(_)))
                .then(|| (CollectedCall::Combinations, alloc::vec![count.as_mut()]))
        }
        _ => None,
    }
}

/// The call a [`retry_collected_arg`] shape was parsed from, with the program's operands moved
/// out of the shape into it, or `None` when `expr` is not one. The resolver checks the call as
/// written, as jq compiles it (its operands are closures), then hands it back to
/// [`restore_collected_arg_call`]. Moving an operand moves none of the boxes inside it, so every
/// `def` body keeps its address.
pub(crate) fn take_collected_arg_call(expr: &mut Expr) -> Option<Expr> {
    let (call, operands) = collected_arg_operands_mut(expr)?;
    let mut taken = operands
        .into_iter()
        .map(|slot| Box::new(core::mem::replace(slot, Expr::Identity)));
    let mut next = || taken.next().expect("each shape holds its call's operands");
    Some(Expr::Builtin(match call {
        CollectedCall::In => Builtin::In(next()),
        CollectedCall::Split => Builtin::SplitRegex(next(), next()),
        CollectedCall::Splits => Builtin::SplitsFlags(next(), next()),
        CollectedCall::Combinations => Builtin::CombinationsN(next()),
    }))
}

/// Puts the operands [`take_collected_arg_call`] moved out of `expr` back, from `call`.
pub(crate) fn restore_collected_arg_call(expr: &mut Expr, call: Expr) {
    let operands = match call {
        Expr::Builtin(Builtin::In(xs) | Builtin::CombinationsN(xs)) => alloc::vec![*xs],
        Expr::Builtin(Builtin::SplitRegex(re, flags) | Builtin::SplitsFlags(re, flags)) => {
            alloc::vec![*re, *flags]
        }
        // patchcov: coverage tolerate-line reason="unreachable: the resolver hands back the call take_collected_arg_call built, and checking a builtin call leaves its variant (#7558)"
        _ => unreachable!("a collected-argument call checks as the same builtin"),
    };
    let (_, slots) = collected_arg_operands_mut(expr).expect("the shape the call was taken from");
    for (slot, operand) in slots.into_iter().zip(operands) {
        *slot = operand;
    }
}

/// Whether a builtin argument yields at most one value, for [`bind_value_args`]:
/// [`yields_at_most_one_value`], which also admits an array or object construction whose parts
/// do. `[f]` is one value however many `f` yields, and `contains(["a", "b"])` or
/// `getpath(["a", "b"])` is the common spelling that rule refuses (it recurses into the array's
/// comma). A wrong refusal only costs an `as` binding; a wrong admission keeps the eager call.
fn binds_at_most_one_value(expr: &Expr) -> bool {
    match expr {
        Expr::Array(_) => true,
        Expr::Paren(inner) | Expr::Optional(inner) => binds_at_most_one_value(inner),
        Expr::Object(entries) => entries.iter().all(|entry| {
            binds_at_most_one_value(&entry.value)
                && match &entry.key {
                    ObjectKey::Literal(_) => true,
                    ObjectKey::Expr(key) => binds_at_most_one_value(key),
                    // yq's bare entry contributes its raw outputs, however many.
                    ObjectKey::Bare => false,
                }
        }),
        _ => yields_at_most_one_value(expr),
    }
}

/// Keywords that are operators or structural words, never the start of a name.
/// yq mode's hyphenated-identifier rule does not apply to them: `true and-1`
/// reads `true and -1` there (yq v4.53.3 answers `true`), so `matches_keyword`
/// keeps the plain word boundary after these (#1890).
const NON_NAME_KEYWORDS: [&str; 8] = ["and", "or", "then", "elif", "else", "end", "catch", "as"];

/// jq 1.7.1's reserved words: the keywords its lexer turns into tokens of their own, which
/// its grammar then refuses where it wants an `IDENT`, so `def if: 1; 2` is a syntax error
/// (#5591). `not` and `__loc__` are not among them (`def not: 1; 2` and `def __loc__: 1; 2`
/// are programs), and none of these is reserved after a `$` (`1 as $if | $if` is `1`) or after a
/// `.` or in an object key, which is a different production. Captured by running each
/// word through `def W: 1; 2` on jq 1.7.1.
const JQ_RESERVED_WORDS: [&str; 17] = [
    "def", "module", "import", "include", "if", "then", "else", "elif", "reduce", "foreach", "end",
    "and", "or", "as", "label", "try", "catch",
];

impl<'a> Parser<'a> {
    #[allow(dead_code)] // STYLE-0005: kept for tests and future use
    fn new(input: &'a str) -> Self {
        Self::with_mode_extensions_and_extra_defs(input, ParserMode::Jq, false, &BTreeSet::new())
    }

    fn with_mode_and_extensions(input: &'a str, mode: ParserMode, jq_extensions: bool) -> Self {
        Self::with_mode_extensions_and_extra_defs(input, mode, jq_extensions, &BTreeSet::new())
    }

    /// Like [`Self::with_mode_and_extensions`], but seeds
    /// [`Self::shadowable_defs`] with `extra` on top of `input`'s own
    /// [`collect_def_names`] scan (#2395).
    ///
    /// `input` is only ever the *main filter's* text, so its own scan cannot
    /// see a `def` that arrives through `include` or `~/.jq` -- those module
    /// bodies are separate texts, loaded and inlined after this parse
    /// finishes. `extra` is how the caller hands those names in.
    ///
    /// It is an over-approximation on exactly the same terms as
    /// `collect_def_names`'s own output: a name in `extra` that turns out not
    /// to be in scope at a given call site costs one wasted double-parse
    /// there and nothing more, because `resolve.rs`'s scope-aware check is
    /// still what decides, per call site, whether the name is genuinely
    /// shadowed.
    fn with_mode_extensions_and_extra_defs(
        input: &'a str,
        mode: ParserMode,
        jq_extensions: bool,
        extra: &BTreeSet<String>,
    ) -> Self {
        // Yq mode refuses `def` without extensions, so no name can be shadowed there. The scan
        // below reads comments and strings too, and a `# def error` would otherwise send a gated
        // form down the shadow path, which does not gate it (#9061).
        let shadowable_defs = if mode == ParserMode::Yq && !jq_extensions {
            BTreeSet::new()
        } else {
            let mut names = collect_def_names(input);
            names.extend(extra.iter().cloned());
            names
        };
        let shadows_operators = mode == ParserMode::Jq
            && OPERATOR_CALL_NAMES
                .iter()
                .any(|name| shadowable_defs.contains(*name));
        Parser {
            input,
            pos: 0,
            mode,
            jq_extensions,
            pattern_depth: 0,
            pattern_computed_keys: 0,
            interp_depth: 0,
            yq_field_name_end: 0,
            yq_parens_end: 0,
            yq_min_max_traversal: (0, 0),
            yq_min_max_hoists: None,
            expr_depth: 0,
            stack_room: if mode == ParserMode::Jq {
                super::eval::native_stack_room()
                    .filter(|&room| room / EXPR_LEVEL_STACK > MAX_EXPR_DEPTH)
            } else {
                None
            },
            chain_links: 0,
            keep_bracket_keys: false,
            call_sites: Vec::new(),
            var_sites: Vec::new(),
            deferred_key_errors: BTreeMap::new(),
            recovery_quiet_until: 0,
            recovery_lexer: None,
            break_sites: Vec::new(),
            def_sites: Vec::new(),
            shadowable_defs,
            shadow_retry_budget: SHADOW_RETRY_BUDGET,
            shadows_operators,
            pair_group_budget: PAIR_GROUP_BUDGET,
            wrong_arity_call: None,
            last_primary_is_term: true,
            expd_operand: false,
            spelled_nulls: Vec::new(),
            spell_tilde_keys: false,
            metadata_by_select: false,
            own_key_writes: false,
            in_path_arg: 0,
            last_primary_ended_generic_optional: false,
            yq_minus_owner: None,
            yq_op_at: 0,
            last_semicolon_end: 0,
            yq_forty_op: None,
            in_yq_forty_rhs: false,
            yq_forty_saw_as: false,
            yq_key_context_seq: 0,
            yq_parent_bracket: false,
        }
    }

    /// yq mode (#8048): record `owner` as the operator whose right side is about to be parsed,
    /// unless an enclosing one already holds [`Self::yq_minus_owner`]. Whether this call took it,
    /// for [`Self::release_yq_minus_owner`].
    #[inline]
    fn claim_yq_minus_owner(&mut self, owner: YqMinusOwner) -> bool {
        let claim = self.mode == ParserMode::Yq && self.yq_minus_owner.is_none();
        if claim {
            self.yq_minus_owner = Some(owner);
        }
        claim
    }

    /// yq mode (#8048): an expression straight after a `;` (a later function argument) is the
    /// right side of yq's `;` operator. Out of line so [`Self::parse_expr`]'s frame, which every
    /// level of nesting pays, gains only the answer.
    ///
    /// Only a `;` token counts: nothing but whitespace and comments stands between it and the
    /// cursor (`with(.a; # c⏎first)`), and a `;` inside a comment (`[ # c;⏎first]`) is none (#8444).
    #[inline(never)]
    fn claim_yq_semicolon_owner(&mut self) -> bool {
        let end = self.last_semicolon_end;
        end != 0
            && self
                .input
                .get(end..self.pos)
                .is_some_and(is_yq_space_or_comments)
            && self.claim_yq_minus_owner(YqMinusOwner::Named(";"))
    }

    /// yq mode (#8444): the `;` just consumed separates the arguments of a jq-only construct
    /// (`reduce`, `foreach`, `limit`, `until`, `while`, `def`), which yq's lexer rejects, so there
    /// is no yq `;` operator for the next argument to be the right side of.
    #[inline]
    fn forget_yq_semicolon(&mut self) {
        self.last_semicolon_end = 0;
    }

    /// yq mode (#8444): parse a jq-only syntax form (`reduce`, `foreach`, `limit`, `until`, `while`,
    /// `repeat`, `try`, `label`, `def`, `if`, all behind `--jq-extensions`) with no owner, as a
    /// string interpolation's slot is: yq has no tree for it to be part of, so a bare `first` in it
    /// keeps jq's reading. An operator inside it claims again as usual. A jq-only builtin's
    /// arguments (`isempty(first)`, `getpath([first])`) are not among them: yq's function arguments
    /// carry the owner (`.a | select(first)` is refused there), so they inherit it here too.
    #[inline(never)]
    fn parse_without_yq_owner(
        &mut self,
        parse: fn(&mut Self) -> Result<Expr, ParseError>,
    ) -> Result<Expr, ParseError> {
        let outer = self.yq_minus_owner.take();
        let parsed = parse(self);
        self.yq_minus_owner = outer;
        parsed
    }

    /// Give back what [`Self::claim_yq_minus_owner`] took, once the right side is parsed.
    #[inline]
    fn release_yq_minus_owner(&mut self, claimed: bool) {
        if claimed {
            self.yq_minus_owner = None;
        }
    }

    /// Peek at the current character without consuming it.
    fn peek(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    /// jq's lexer takes `?//` as a single pattern-alternative token.
    fn at_postfix_question(&self) -> bool {
        self.peek() == Some('?') && !(self.mode == ParserMode::Jq && self.peek_str(3) == "?//")
    }

    /// Peek at the next up to `n` bytes, for comparing against a short ASCII
    /// operator spelling (`..`, `::`, `|=`, `?//`, ...) -- so `n` is a byte
    /// count, not a character count.
    ///
    /// #2975: `self.pos + n` can land inside a multi-byte character rather
    /// than on it, e.g. `.a（` after consuming `.a` -- `self.pos` sits right
    /// before the 3-byte '（', and `pos + 2` lands mid-character. Real jq
    /// reports a compile error for this input (confirmed live against
    /// `/usr/bin/jq` 1.7.1: exit 3, `syntax error, unexpected
    /// INVALID_CHARACTER`); naively slicing at that byte offset panics
    /// instead. Rounding `end` down to the nearest character boundary is
    /// always safe: no call site's own comparison target (an equality check
    /// against a fixed ASCII literal, or -- the one exception, line ~1847's
    /// unary-minus lookahead -- a `.chars().nth(1)` extraction) can be
    /// satisfied by a multi-byte character, so a shortened slice only ever
    /// produces "not equal" or "no second character", exactly the same
    /// harmless outcome a slice that ran off the end of `input` already
    /// produces via the existing `.min(self.input.len())`.
    fn peek_str(&self, n: usize) -> &str {
        let end = (self.pos + n).min(self.input.len());
        let end = floor_char_boundary(self.input, end, self.pos);
        &self.input[self.pos..end]
    }

    /// The four hex digits of a `\uXXXX` escape, the `\u` already consumed.
    fn parse_hex4(&mut self) -> Result<u32, ParseError> {
        let mut code = 0;
        for _ in 0..4 {
            let Some(d) = self.peek().and_then(|c| c.to_digit(16)) else {
                return Err(ParseError::new("invalid unicode escape", self.pos));
            };
            self.next();
            code = code * 16 + d;
        }
        Ok(code)
    }

    /// A `\uXXXX` escape in a string literal, the `\u` already consumed, as jq 1.7.1
    /// reads it: a high surrogate must be followed by `\u` and a low one and the pair is one
    /// character (#5590), a high surrogate on its own is a compile error, and a lone low
    /// surrogate is U+FFFD.
    fn parse_unicode_escape(&mut self) -> Result<char, ParseError> {
        let code = self.parse_hex4()?;
        if !(0xD800..0xE000).contains(&code) {
            return Ok(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
        }
        if code >= 0xDC00 {
            return Ok(char::REPLACEMENT_CHARACTER);
        }
        const LONE: &str = "invalid surrogate pair escape";
        if self.peek_str(2) != "\\u" {
            return Err(ParseError::new(LONE, self.pos));
        }
        self.next();
        self.next();
        let low = self.parse_hex4()?;
        if !(0xDC00..0xE000).contains(&low) {
            return Err(ParseError::new(LONE, self.pos));
        }
        Ok(
            char::from_u32(0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00))
                .unwrap_or(char::REPLACEMENT_CHARACTER),
        )
    }

    /// Consume and return the current character.
    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        if c == ';' {
            self.last_semicolon_end = self.pos;
        }
        Some(c)
    }

    /// Skip whitespace and comments.
    /// Comments start with `#` and run to the end of the line.
    fn skip_ws(&mut self) {
        loop {
            match self.peek() {
                Some(c) if is_program_whitespace(c) => {
                    self.next();
                }
                Some('#') => {
                    // Skip the comment to the end of its line. Not through `next`, so a `;` in it
                    // is no `;` token (#8444).
                    let rest = &self.input[self.pos..];
                    self.pos += rest.find('\n').map_or(rest.len(), |at| at + 1);
                }
                _ => break,
            }
        }
    }

    /// In yq mode, skip Go's `\s` (space, tab, newline, form feed, CR). Three of yq v4.53.3's token
    /// regexes absorb it where the whitespace token takes only `[ \t\n]+`: `:\s*`, the six
    /// comparison operators (`\s*==\s*`, `\s*<\s*`, ...) and `comments\s*=` / `comments\s*|=`.
    /// A CR or form feed anywhere else is `invalid input text` (#5616). jq mode has no such token.
    fn skip_yq_space(&mut self) {
        if self.mode != ParserMode::Yq {
            return;
        }
        while self
            .peek()
            .is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
        {
            self.next();
        }
    }

    /// Whether the next characters spell a comparison operator.
    fn at_comparison_op(&self) -> bool {
        matches!(self.peek_str(2), "==" | "!=") || matches!(self.peek(), Some('<' | '>'))
    }

    /// `skip_ws()` after the `.` of a path, except in yq mode when a name character follows
    /// at once: yq's name takes tab, carriage return, U+00A0 and `#` as part of the key
    /// (`.<TAB>a` is the key `\ta`, `.#c` the key `#c`), so there is no whitespace or comment
    /// to skip (#4237).
    fn skip_ws_after_dot(&mut self) {
        if !(self.mode == ParserMode::Yq && self.peek().is_some_and(is_yq_path_element_char)) {
            self.skip_ws();
        }
    }

    /// Check if we're at the end of input.
    fn is_eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    /// Get the 1-based line number at the current position.
    fn current_line(&self) -> usize {
        1 + self.input[..self.pos]
            .bytes()
            .filter(|&b| b == b'\n')
            .count()
    }

    /// Consume a specific character or return error.
    fn expect(&mut self, expected: char) -> Result<(), ParseError> {
        self.skip_ws();
        match self.peek() {
            Some(c) if c == expected => {
                self.next();
                Ok(())
            }
            Some(c) => Err(ParseError::new(
                format!("expected '{expected}', found '{c}'"),
                self.pos,
            )),
            None => Err(ParseError::new(
                format!("expected '{expected}', found end of input"),
                self.pos,
            )),
        }
    }

    /// Consumes and discards any further `; expr` arguments past the
    /// arity real yq's evaluator actually reads, in yq mode only -- shared
    /// by `sub(re; s; flags[, ...])` (#1122) and `split(re; flags[, ...])`
    /// (#1439), the two builtins confirmed live against yq v4.53.3 to have
    /// this same fixed-AST-slot-past-arity-N upstream Go bug shape. Each
    /// caller parses its own required arguments first and calls this only
    /// once positioned at the (possibly absent) first extra `;`; the
    /// parsed-and-discarded expressions are never evaluated, matching how
    /// neither builtin's yq-mode evaluator arm reads past its own last
    /// used argument either. A no-op in jq mode, and a no-op if there is
    /// no further `;` to consume -- callers don't need their own mode
    /// check before calling this.
    fn parse_yq_arity_leniency_tail(&mut self) -> Result<(), ParseError> {
        if self.mode == ParserMode::Yq {
            while self.peek() == Some(';') {
                self.next();
                self.skip_ws();
                self.parse_expr()?;
                self.skip_ws();
            }
        }
        Ok(())
    }

    /// #6769: yq reads the arguments of `sub` and `with_dtf` as the left and right child of whatever
    /// node holds them (`getSubstituteParameters`, `withDateTimeFormat`), so a comma spells them as
    /// well as `;` does: `sub("dogs", "cats")`, `with_dtf("%Y", .a += "3h")`. The first child is
    /// the pattern (the layout), and the rest is the replacement (the body), a comma again when it
    /// holds several (`sub("a", "X", "Y")` reads `X`, the first output). Parentheses are only
    /// grouping there, so `sub(("a", "X"))` is the same call.
    ///
    /// `first` is what `parse_expr` read before a `)`. Yq mode only: jq has no such spelling, and
    /// `succinctly jq` keeps refusing it. Anything but a comma of two or more is handed back.
    fn split_yq_comma_arguments(&self, name: &str, first: Expr) -> Result<(Expr, Expr), Expr> {
        // A `def` of the same name (`--jq-extensions` only) may take the one comma argument.
        if self.mode != ParserMode::Yq || self.shadowable_defs.contains(name) {
            return Err(first);
        }
        let mut inner = &first;
        while let Expr::Paren(next) = inner {
            inner = next;
        }
        let Expr::Comma(items) = inner else {
            return Err(first);
        };
        if items.len() < 2 {
            return Err(first);
        }
        let mut rest = items[1..].to_vec();
        let replacement = if rest.len() == 1 {
            rest.remove(0)
        } else {
            Expr::Comma(rest)
        };
        Ok((items[0].clone(), replacement))
    }

    /// Take yq's null literal at the cursor, whose first character is `c`, when it is spelled
    /// other than `null`, recording the spelling in [`Self::spelled_nulls`]: `~` (#5456), or
    /// `null` in another case (`Null`, `NULL`, `nUlL`), which yq's lexer reads
    /// case-insensitively (#8182). Yq mode only, the caller's guard: `succinctly jq 'Null'` stays
    /// an undefined function. Out of line, so the recursive primary-parse frame stays as it was.
    #[inline(never)]
    fn take_yq_spelled_null(&mut self, c: char) -> bool {
        let len = if c == '~' {
            1
        } else {
            match self.input.get(self.pos..self.pos + 4) {
                Some(word)
                    if word != "null"
                        && word.eq_ignore_ascii_case("null")
                        && self.matches_spelling(word) =>
                {
                    4
                }
                _ => return false,
            }
        };
        self.spelled_nulls
            .push(&self.input[self.pos..self.pos + len]);
        self.pos += len;
        true
    }

    /// Check if current position matches a keyword (followed by non-ident char).
    fn matches_keyword(&self, keyword: &str) -> bool {
        self.matches_spelling(keyword)
            || (self.mode == ParserMode::Yq
                && yq_spellings_of(keyword).any(|spelling| self.matches_spelling(spelling)))
    }

    /// Whether the input is at `keyword` exactly as spelled, with no name character after it.
    fn matches_spelling(&self, keyword: &str) -> bool {
        if !self.input[self.pos..].starts_with(keyword) {
            return false;
        }
        // Check that keyword is not followed by alphanumeric or underscore
        let after = self.pos + keyword.len();
        if after >= self.input.len() {
            return true;
        }
        let next_char = self.input[after..].chars().next();
        // #1890: in yq mode `sin-approx` is one identifier, so `sin` is not a
        // keyword match there (yq's unspaced `-` after a word is never
        // subtraction; `sin - approx` still is). Operators and structural
        // words never begin a name, so `-` after them stays a boundary:
        // `true and-1` is `true and (-1)` in yq too.
        !matches!(next_char, Some(c) if is_ident_continue_char(c))
            && (NON_NAME_KEYWORDS.contains(&keyword) || !self.yq_hyphen_continues_ident(after))
    }

    /// yq mode's hyphenated-identifier extension: the `-` at byte offset `at`
    /// continues an identifier when an identifier character follows it
    /// (`a-b`, `sin-approx`, `x-1`). A trailing or spaced `-` does not, and jq
    /// mode never continues one. One definition for [`Self::parse_ident`] and
    /// [`Self::matches_keyword`], so the two cannot disagree on where a
    /// token ends (#1890).
    fn yq_hyphen_continues_ident(&self, at: usize) -> bool {
        self.mode == ParserMode::Yq
            && self.input[at..].starts_with('-')
            && self.input[at + 1..]
                .chars()
                .next()
                .is_some_and(is_ident_continue_char)
    }

    /// Whether `$ENV` and `$__loc__` are jq's pseudo-variables, the environment object and the
    /// `{file, line}` location (#7616, #7997): always in jq mode and under `--jq-extensions`; in
    /// plain yq mode each is an ordinary variable name, as in yq, which a program can bind.
    fn jq_pseudo_vars(&self) -> bool {
        self.mode == ParserMode::Jq || self.jq_extensions
    }

    /// Real yq's lexer has no token for jq-only surface like `paths`,
    /// `getpath`, `limit`, `gsub`/`scan`/`splits`, etc. -- gated behind
    /// `--jq-extensions` (#1512) so yq mode matches that rejection by
    /// default, the same way `?//` is gated to jq mode only in
    /// `parse_pattern_alternatives` below. Call sites must invoke this
    /// before consuming the keyword, so a rejected keyword's position is
    /// still where the caller expects.
    fn reject_unless_jq_extensions(&self, name: &str) -> Result<(), ParseError> {
        self.reject_unless_jq_extensions_at(name, self.pos)
    }

    /// Same as [`reject_unless_jq_extensions`], but reports the rejection at
    /// an explicit position instead of the parser's current one. For a
    /// keyword whose gated/ungated form can only be told apart by looking
    /// past it (`path` vs. `path(f)`, #2430), the keyword must already be
    /// consumed before that lookahead runs -- this lets the error still
    /// point at the keyword's own start, matching every other gated name's
    /// convention, instead of wherever the lookahead left `self.pos`.
    fn reject_unless_jq_extensions_at(&self, name: &str, pos: usize) -> Result<(), ParseError> {
        self.reject_unless_jq_extensions_surface(name, pos, "builtin surface")
    }

    /// The one definition of the `--jq-extensions` gate: yq mode without the flag refuses `name`
    /// at `pos`, with the kind of surface the flag opts back into (`builtin surface`, `operators`)
    /// in the message. Every gated construct goes through here.
    fn reject_unless_jq_extensions_surface(
        &self,
        name: &str,
        pos: usize,
        surface: &str,
    ) -> Result<(), ParseError> {
        if self.mode == ParserMode::Yq && !self.jq_extensions {
            return Err(ParseError::new(
                format!(
                    "\"{name}\" is not part of yq's syntax; pass --jq-extensions to enable \
                     succinctly's jq-compatible {surface}"
                ),
                pos,
            ));
        }
        Ok(())
    }

    /// Unlike [`reject_unless_jq_extensions`], `--jq-extensions` never
    /// rescues this rejection: `input`/`inputs`/`input_line_number` (#1507)
    /// need real per-document driver-loop coordination yq mode's
    /// cursor-native document loop doesn't have (see
    /// `input_builtins_unsupported_in_yq_mode`, `src/jq/eval.rs`), unlike
    /// every other jq-only builtin the flag actually unlocks. Routing them
    /// through `reject_unless_jq_extensions` instead of this function once
    /// reopened the exact bug #1507 fixed, one layer down: passing the flag
    /// let the keyword parse, so an *unreached* branch (`if false then
    /// input else . end`) went right back to silently succeeding, since the
    /// eval-time-only dispatch check in `eval.rs` never runs for a branch
    /// that's never evaluated. Rejecting unconditionally here, regardless
    /// of the flag, is reachability-independent by construction -- the same
    /// property that made the flag-gated fix work for every *other* jq-only
    /// builtin in the first place.
    fn reject_in_yq_mode(&self, name: &str) -> Result<(), ParseError> {
        if self.mode == ParserMode::Yq {
            return Err(ParseError::new(
                format!("{name} is not supported in yq mode"),
                self.pos,
            ));
        }
        Ok(())
    }

    /// Scan a run of yq merge-flag characters (`+ ? n d c`, any order,
    /// repeats allowed) starting at the current position. Matches real yq's
    /// lexer, which greedily consumes these characters with no regard for
    /// what follows (e.g. `*nan` tokenizes as flag `n` + leftover `an`, a
    /// lex error in real yq too — not a jq `nan` literal).
    fn scan_merge_flags(&mut self) -> MergeFlags {
        let mut flags = MergeFlags::default();
        while let Some(c) = self.peek() {
            match c {
                '+' => flags.append_arrays = true,
                '?' => flags.only_existing = true,
                'n' => flags.only_new = true,
                'd' => flags.deep_merge_arrays = true,
                'c' => flags.clobber_tags = true,
                _ => break,
            }
            self.next();
        }
        flags
    }

    /// Check if after consuming a keyword, the next non-whitespace character is '('.
    /// This is used to determine if a no-arg builtin should be parsed as a builtin
    /// or as a user-defined function call.
    fn peek_after_keyword_is_paren(&self, keyword: &str) -> bool {
        let after = self.pos + keyword.len();
        // Skip whitespace after keyword
        let rest = &self.input[after..];
        // yq reads empty parentheses as none (#9078).
        if self.mode == ParserMode::Yq && empty_parens_len(rest.trim_start()).is_some() {
            return false;
        }
        for c in rest.chars() {
            if is_program_whitespace(c) {
                continue;
            }
            return c == '(';
        }
        false
    }

    /// Consume a keyword.
    fn consume_keyword(&mut self, keyword: &str) {
        // The spelling the input has: `keyword` itself, or in yq mode one of its other spellings.
        if self.mode == ParserMode::Yq && !self.input[self.pos..].starts_with(keyword) {
            if let Some(spelling) =
                yq_spellings_of(keyword).find(|spelling| self.matches_spelling(spelling))
            {
                self.pos += spelling.len();
                return;
            }
        }
        self.pos += keyword.len();
    }

    /// The argument of yq's `env(..)` and `strenv(..)` (#7070): yq's lexer reads the raw text up to
    /// the first `)` as the variable name (`env("NAME")` names a variable with the quotes in it,
    /// `strenv(a;b)` one called `a;b`, `strenv( X )` one with the blanks), and an empty argument is
    /// invalid. Called just after the `(`; consumes the closing `)`.
    fn parse_yq_env_name(&mut self) -> Result<String, ParseError> {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c == ')' {
                break;
            }
            self.next();
        }
        let name = self.input[start..self.pos].to_string();
        if name.is_empty() {
            return Err(ParseError::new("expected identifier, found ')'", start));
        }
        self.expect(')')?;
        Ok(name)
    }

    /// Parse an identifier (field name or keyword).
    fn parse_ident(&mut self) -> Result<String, ParseError> {
        let start = self.pos;

        // First character must be alphabetic or underscore
        match self.peek() {
            Some(c) if is_ident_start_char(c) => {
                self.next();
            }
            Some(c) => {
                return Err(ParseError::new(
                    format!("expected identifier, found '{c}'"),
                    self.pos,
                ));
            }
            None => {
                return Err(ParseError::new(
                    "expected identifier, found end of input",
                    self.pos,
                ));
            }
        }

        // Subsequent characters can be alphanumeric or underscore
        // In Yq mode, also allow hyphens (but not at the end)
        while let Some(c) = self.peek() {
            if is_ident_continue_char(c) {
                self.next();
            } else if self.yq_hyphen_continues_ident(self.pos) {
                // In Yq mode, allow hyphen if followed by valid ident char
                self.next(); // consume the hyphen
            } else {
                break;
            }
        }

        Ok(self.input[start..self.pos].to_string())
    }

    /// Parse an unquoted field name. In yq the name is the longest run of
    /// [`is_yq_path_element_char`] bytes, so `?`, `/`, a tab, a carriage return, a
    /// nonbreaking space (U+00A0) and every operator character belong to it
    /// (`.x?//1` reads `x?//1`, `.a+1` reads `a+1`; #3377, #4237); a final `?` is left for
    /// the navigation-optional parser, so `.x??` reads `x?` optionally.
    ///
    /// The bytes that are not whitespace to yq (tab, carriage return, U+00A0) are why the
    /// callers do not `skip_ws()` before this in yq mode when such a byte follows the `.`
    /// (see [`Self::skip_ws_after_dot`]): confirmed live against yq v4.53.3 with
    /// `{"x\t":7}` / `.x\t?` (and `.x\t` with no suffix at all): both print `7`, not
    /// `null`. A literal space or newline does end a name (`unexpected '?' after
    /// whitespace` below, #3370).
    fn parse_field_ident(&mut self) -> Result<String, ParseError> {
        // Yq accepts an empty name before the optional marker (`.?`), and
        // a leading `?` can itself be part of a longer unquoted name (`.??`).
        // #2800: a leading `*` (`.*`, `.*c`, `.**`) and a leading digit (`.1`) start a name
        // too: real yq's unquoted field is any run of the bytes below, so `.ab*` and `.a*b` are
        // wildcard keys (`matchKey`) and `.1` is the key `1`, where `.a*2` is the key `a*2`
        // and not a product (`.a * 2` is).
        //
        // #4237: and so does any other character yq's lexer allows in a name that is not an
        // identifier start (`.>1`, `.+1`, `.$x`, `.@x`): the run below takes the rest.
        let mut name = if self.mode == ParserMode::Yq
            && self
                .peek()
                .is_some_and(begins_yq_name_outside_an_identifier)
        {
            String::new()
        } else {
            self.parse_ident()?
        };
        if self.mode != ParserMode::Yq {
            return Ok(name);
        }

        let suffix_start = self.pos;
        // yq keeps every byte `is_yq_path_element_char` allows, operators after a plain
        // name included (`.a+1` is the key `a+1`, #4079/#4237), and so does the run below.
        while self.peek().is_some_and(is_yq_path_element_char) {
            self.next();
        }
        if self.pos > suffix_start && self.input.as_bytes()[self.pos - 1] == b'?' {
            self.pos -= 1;
        }
        name.push_str(&self.input[suffix_start..self.pos]);
        self.yq_field_name_end = self.pos;

        Ok(name)
    }

    /// yq's hexadecimal integer token at the cursor, `0[xX][0-9a-fA-F]+` (#7615); `None` when the
    /// text there is not one.
    ///
    /// yq's lexer reads the digits with `strconv.ParseInt(digits, 16, 64)` and keeps the token as
    /// the node's text, so the literal is the integer a document's `0x10` is: the value 16 for
    /// arithmetic, its spelling for `tostring`, `==`, `unique` and a YAML write (#2802). The token
    /// has no sign (`-0x10` is the number `-0` and then an `x`, refused in both tools), and no `_`
    /// or fraction (`0x_1`, `0x1.8` are refused). A value past `i64` is a lexer error worded as
    /// Go's. jq has no hex literal, so jq mode never calls this.
    fn parse_yq_hex_literal(&mut self) -> Result<Option<Literal>, ParseError> {
        let start = self.pos;
        let [b'0', b'x' | b'X', rest @ ..] = &self.input.as_bytes()[start..] else {
            return Ok(None);
        };
        let digits = rest.iter().take_while(|b| b.is_ascii_hexdigit()).count();
        if digits == 0 {
            return Ok(None);
        }
        let spelled = &self.input[start..start + 2 + digits];
        let Ok(n) = i64::from_str_radix(&spelled[2..], 16) else {
            return Err(yq_hex_out_of_range(&spelled[2..], start));
        };
        let literal = Literal::NumberLiteral(NumberRepr::Int(n), spelled.to_string());
        self.pos = start + spelled.len();
        Ok(Some(literal))
    }

    /// Parse a number literal (integer or float).
    ///
    /// jq mode also reads one with no integer part (`.5`, `.00005`, #5299): the caller has
    /// checked a digit follows the `.`. The text is then read as if it began `0`, which is
    /// the spelling jq's decNumber prints it with (`.50` is `0.50`). A `.` with no fraction
    /// digits is dropped the same way (`1.e1` is read as `1e1`, #5614).
    fn parse_number_literal(&mut self) -> Result<Literal, ParseError> {
        let start = self.pos;

        if self.mode == ParserMode::Yq {
            if let Some(hex) = self.parse_yq_hex_literal()? {
                return Ok(hex);
            }
        }

        // Optional negative sign
        if self.peek() == Some('-') {
            self.next();
        }

        let leading_dot = self.pos == start && self.peek() == Some('.');
        if !leading_dot {
            // Must have at least one digit
            match self.peek() {
                Some(c) if c.is_ascii_digit() => {
                    self.next();
                }
                _ => {
                    return Err(ParseError::new("expected digit", self.pos));
                }
            }

            // Consume remaining digits
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    self.next();
                } else {
                    break;
                }
            }
        }

        // Check for decimal point
        let mut empty_fraction_dot = None;
        if self.peek() == Some('.') {
            // jq's lexer takes the longest match, `1.`, and reads the rest as a field access
            // (`1..e1` indexes the number 1, #5615); yq mode keeps stopping before `..`.
            if self.mode == ParserMode::Jq || self.peek_str(2) != ".." {
                let dot = self.pos - start;
                self.next(); // consume the dot
                let fraction_start = self.pos;

                // Consume fractional digits
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() {
                        self.next();
                    } else {
                        break;
                    }
                }
                // yq's lexer has no number token for `5.` (#5452).
                if self.pos == fraction_start {
                    self.reject_unless_jq_extensions_at("number with a trailing '.'", start)?;
                    empty_fraction_dot = Some(dot);
                }
            }
        }

        // Check for exponent
        // #7496: jq's lexer takes `[eE][+-]?[0-9]+` or nothing (longest match), so `2else` is
        // the number `2` and the keyword `else`; an `e` with no digit after it is not consumed.
        let exponent_len = number_exponent_len(&self.input.as_bytes()[self.pos..]);
        // #9084: yq's lexer takes an exponent only after one non-zero digit (`1e5`, `1.5e5`), so
        // `12e5` is the number `12` and then the text `e5`, which no rule takes.
        if self.mode == ParserMode::Yq
            && exponent_len > 0
            && !self.jq_extensions
            && !yq_mantissa_takes_exponent(&self.input[start..self.pos])
        {
            // A mantissa out of range is refused for that first, as yq converts the token it has
            // taken before it lexes on (`99999999999999999999e5`).
            return Err(
                yq_number_literal_out_of_range(&self.input[start..self.pos]).map_or_else(
                    || yq_invalid_input_text(self.input, self.pos),
                    |message| ParseError::new(message, start),
                ),
            );
        }
        for _ in 0..exponent_len {
            self.next();
        }

        let spelled = &self.input[start..self.pos];
        let rewritten;
        let num_str = if leading_dot {
            rewritten = format!("0{spelled}");
            rewritten.as_str()
        } else if let Some(dot) = empty_fraction_dot.filter(|_| self.mode == ParserMode::Jq) {
            // `1.e1` is the decNumber `1e1`: an empty fraction adds no digit, and jq prints it
            // `1E+1` like the spelling without the dot (#5614).
            rewritten = format!("{}{}", &spelled[..dot], &spelled[dot + 1..]);
            rewritten.as_str()
        } else {
            spelled
        };
        // #5615: jq reads the digits as a decNumber, which drops redundant leading zeros
        // (`00e1` is `0E+1`, `007.50` is `7.50`); RFC 8259 forbids them, so without this the
        // spelling fails the validity check below and collapses to the double.
        let trimmed;
        let num_str = if self.mode == ParserMode::Jq {
            trimmed = strip_redundant_leading_zeros(num_str);
            trimmed.as_deref().unwrap_or(num_str)
        } else {
            num_str
        };
        // #9069: yq refuses an integer past `i64` and a float past `f64` as it lexes them.
        if self.mode == ParserMode::Yq {
            if let Some(message) = yq_number_literal_out_of_range(num_str) {
                return Err(ParseError::new(message, start));
            }
        }
        // #2936: the literal's double follows the mode. jq reads a program
        // literal through the same 17-digit decNumber rounding it applies to
        // a document number (`2.7293109604053567083 + 0` is
        // `2.7293109604053565` there, the plain parse's `…357`), and real yq
        // parses with Go's correctly-rounded `ParseFloat`, which the plain
        // parse already is. `fold_index_key` and the unary-minus fold below
        // both read this `repr` rather than re-parsing, so this is the one
        // site the parser decides it at; the negation the fold applies is
        // exact, and the rounding is sign-symmetric, so `-X` stays right.
        let parsed = match self.mode {
            ParserMode::Jq => parse_i64_or_f64_in::<JqSemantics>(num_str),
            ParserMode::Yq => parse_i64_or_f64_in::<YqSemantics>(num_str),
        };
        let Some(repr) = parsed else {
            return Err(ParseError::new("invalid number", start));
        };
        // #1035: keep the literal's own source spelling (e.g. `1.500`,
        // `1e2`) instead of immediately collapsing it to a freshly-formatted
        // f64/i64 -- matches how document-parsed numbers already preserve
        // their spelling via `OwnedValue::NumberLiteral`. Only for
        // RFC-8259-valid spellings, though: jq's own filter grammar is
        // looser than JSON's (`1.`/`007` are valid jq number tokens jq
        // itself reformats to `1`/`7`), and echoing one of those verbatim
        // through `NumberLiteral` would leak invalid JSON out through
        // `@json`/string interpolation -- `from_number_bytes` gates on the
        // identical check for document numbers, for the identical reason
        // (see its own doc comment).
        //
        // #7999: yq's lexer keeps an integer token's text, so in yq mode `01`, `007` and `-01`
        // are the spelled integers a document's are (#2802), as a hex `0x1` is (#7615): `01 |
        // tostring` is `"01"`, `1 == 01` is `false`, and `.m[01]` names the key `01`.
        let yq_spelled_int = self.mode == ParserMode::Yq
            && matches!(repr, NumberRepr::Int(_))
            && num_str
                .strip_prefix('-')
                .unwrap_or(num_str)
                .bytes()
                .all(|b| b.is_ascii_digit());
        if yq_spelled_int || crate::json::validate::is_valid_number(num_str.as_bytes()) {
            Ok(Literal::NumberLiteral(repr, num_str.to_string()))
        } else {
            Ok(match repr {
                NumberRepr::Int(i) => Literal::int(i),
                NumberRepr::Float(f) => Literal::float(f),
            })
        }
    }

    /// Parse a string literal or string interpolation.
    /// Returns either a simple string literal or a StringInterpolation expression.
    fn parse_string_or_interpolation(&mut self) -> Result<Expr, ParseError> {
        // yq's lexer ends an interpolation slot at the first `"`, so a string literal inside
        // one is jq syntax (#5452).
        if self.interp_depth > 0 {
            self.reject_unless_jq_extensions("string literal inside \\(...)")?;
        }
        self.expect('"')?;
        let mut parts: Vec<StringPart> = Vec::new();
        let mut current_literal = String::new();
        // #7063: an unclosed `\(` makes yq skip every interpolation of its string. With
        // `--jq-extensions` a slot may hold a string literal, so the text's end is not known up front.
        let interpolations_closed = self.mode != ParserMode::Yq
            || self.jq_extensions
            || !yq_string_interpolation()
            || yq_string_interpolations_are_closed(&self.input[self.pos..]);

        // Where the run of escapes the parse is in began (#7445): see `fail_escape_run`.
        let mut escape_run: Option<usize> = None;
        loop {
            match self.peek() {
                None => {
                    return Err(ParseError::new("unterminated string", self.pos));
                }
                Some('"') => {
                    self.next();
                    break;
                }
                Some('\\') => {
                    // #7063: yq reads a run of backslashes before `(` by its own rule, not left to
                    // right: see `yq_backslash_run_starts_interpolation`. With
                    // `--string-interpolation=false` (#7025) a `\(` is never a start, and that flag has
                    // its own reading of the run below.
                    if self.mode == ParserMode::Yq && yq_string_interpolation() {
                        let run = self.input[self.pos..]
                            .bytes()
                            .take_while(|&b| b == b'\\')
                            .count();
                        if self.input[self.pos + run..].starts_with('(') {
                            for _ in 0..run {
                                self.next();
                            }
                            self.next();
                            let starts = yq_backslash_run_starts_interpolation(run);
                            if interpolations_closed && starts {
                                current_literal.extend(core::iter::repeat_n('\\', run / 4));
                                self.parse_interpolation_slot(&mut parts, &mut current_literal)?;
                            } else {
                                // Text: the run and the `(` stay, by the count yq keeps (#7063).
                                let kept = if interpolations_closed {
                                    yq_backslashes_kept(run)
                                } else {
                                    yq_backslashes_kept_in_a_string_that_skips_interpolation(run)
                                };
                                current_literal.extend(core::iter::repeat_n('\\', kept));
                                current_literal.push('(');
                            }
                            continue;
                        }
                        // #7102: a run before any other character, with every interpolation of the
                        // string closed, collapses twice: `push_yq_backslash_run`. A string with an
                        // unclosed `\(` collapses once, as below.
                        if interpolations_closed {
                            for _ in 0..run {
                                self.next();
                            }
                            let next = self.peek();
                            if push_yq_backslash_run(&mut current_literal, run, next).is_some() {
                                self.next();
                            }
                            continue;
                        }
                    }
                    let backslash_at = self.pos;
                    self.next();
                    // #4916: yq reads a short list of escapes and keeps any other backslash as text.
                    if self.mode == ParserMode::Yq {
                        // #7025: `--string-interpolation=false` keeps `\(` as text. yq leaves the
                        // backslash pair in front of a `(` alone (`\\(` stays two characters), so
                        // that pair is not read as an escape here either.
                        if !yq_string_interpolation() {
                            if self.peek() == Some('(') {
                                self.next();
                                current_literal.push_str("\\(");
                                continue;
                            }
                            if self.peek() == Some('\\')
                                && self.input.as_bytes().get(self.pos + 1) == Some(&b'(')
                            {
                                self.next();
                                current_literal.push_str("\\\\");
                                continue;
                            }
                        }
                        if let Some(c) = self.peek().filter(|&c| c != '(') {
                            self.next();
                            push_yq_string_escape(&mut current_literal, c);
                            continue;
                        }
                    }
                    if self.peek() != Some('(') {
                        escape_run.get_or_insert(backslash_at);
                    }
                    match self.peek() {
                        // String interpolation: \(expr)
                        Some('(') => {
                            escape_run = None;
                            self.next();
                            self.parse_interpolation_slot(&mut parts, &mut current_literal)?;
                        }
                        Some('"') => {
                            self.next();
                            current_literal.push('"');
                        }
                        Some('\\') => {
                            self.next();
                            current_literal.push('\\');
                        }
                        Some('/') => {
                            self.next();
                            current_literal.push('/');
                        }
                        Some('n') => {
                            self.next();
                            current_literal.push('\n');
                        }
                        Some('r') => {
                            self.next();
                            current_literal.push('\r');
                        }
                        Some('t') => {
                            self.next();
                            current_literal.push('\t');
                        }
                        Some('b') => {
                            self.next();
                            current_literal.push('\x08');
                        }
                        Some('f') => {
                            self.next();
                            current_literal.push('\x0C');
                        }
                        Some('u') => {
                            self.next();
                            match self.parse_unicode_escape() {
                                Ok(c) => current_literal.push(c),
                                Err(error) if self.mode == ParserMode::Jq => {
                                    self.fail_escape_run(
                                        escape_run.take().unwrap_or(backslash_at),
                                        error,
                                    );
                                }
                                Err(error) => return Err(error),
                            }
                        }
                        Some(c) => {
                            let error = ParseError::new(
                                format!("invalid escape sequence '\\{c}'"),
                                self.pos,
                            );
                            if self.mode != ParserMode::Jq {
                                return Err(error);
                            }
                            self.fail_escape_run(escape_run.take().unwrap_or(backslash_at), error);
                        }
                        None => {
                            return Err(ParseError::new("unterminated string", self.pos));
                        }
                    }
                }
                Some(c) => {
                    escape_run = None;
                    self.next();
                    current_literal.push(c);
                }
            }
        }

        // If no interpolations, return a simple string literal
        if parts.is_empty() {
            let s = crate::jq::SharableString::from(current_literal);
            let s = if self.mode == ParserMode::Yq {
                crate::jq::eval_generic::yq_mark_text_string(s)
            } else {
                s
            };
            return Ok(Expr::Literal(Literal::String(s)));
        }

        // Add final literal if any
        if !current_literal.is_empty() {
            parts.push(StringPart::Literal(current_literal));
        }

        Ok(Expr::StringInterpolation(parts))
    }

    /// The slot of a string interpolation, `\(expr)`, with the `\(` already read: the literal so far
    /// becomes a part, then `expr` and its `)` (#7063 shares it between both ways of reaching a slot).
    fn parse_interpolation_slot(
        &mut self,
        parts: &mut Vec<StringPart>,
        current_literal: &mut String,
    ) -> Result<(), ParseError> {
        if self.mode == ParserMode::Yq {
            return self.parse_yq_interpolation_slot(parts, current_literal);
        }
        // Save current literal if any
        if !current_literal.is_empty() {
            parts.push(StringPart::Literal(core::mem::take(current_literal)));
        }
        self.interp_depth += 1;
        let expr = self.parse_expr();
        self.interp_depth -= 1;
        let expr = expr?;
        self.skip_ws();
        self.expect(')')?;
        parts.push(StringPart::Expr(Box::new(expr)));
        Ok(())
    }

    /// yq mode's `\(expr)` slot (#8472): yq lexes and parses an interpolation slot lazily, only
    /// when the enclosing string is evaluated, so a closed slot whose expression yq's lexer,
    /// parser or tree builder refuses (`"\(.a | first)"`, `"\(-.a)"`, `"\(if)"`, `"\(1 +)"`) is
    /// never refused behind a short-circuit (`.[0] // ...`, `true or ...`, `false and ...`).
    ///
    /// Finds the slot's closing `)` up front, parses the slice in an isolated sub-`Parser` so no
    /// dirty parser state can leak on failure, and stores any refusal as an `Expr::Error` part
    /// that raises only when the string is built. When no matching `)` exists before an unescaped
    /// `"` or EOF (e.g. #5452's `"\("x")"` without `--jq-extensions`, or an unterminated string),
    /// falls back to the inline parse so those outer syntax errors stay immediate.
    fn parse_yq_interpolation_slot(
        &mut self,
        parts: &mut Vec<StringPart>,
        current_literal: &mut String,
    ) -> Result<(), ParseError> {
        if !current_literal.is_empty() {
            parts.push(StringPart::Literal(core::mem::take(current_literal)));
        }
        let slot_start = self.pos;
        let close_rel = if self.jq_extensions {
            yq_scan_jq_ext_slot_end(&self.input[slot_start..])
        } else {
            yq_scan_interpolation_slot_end(&self.input[slot_start..]).ok()
        };
        let Some(rel_close) = close_rel else {
            // Unclosed slot or unescaped `"` inside slot (#5452 / #7105): let the inline parse
            // report the outer syntax / `--jq-extensions` error immediately.
            self.interp_depth += 1;
            let outer_owner = self.yq_minus_owner.take();
            let expr = self.parse_expr();
            self.yq_minus_owner = outer_owner;
            self.interp_depth -= 1;
            expr?;
            self.skip_ws();
            self.expect(')')?;
            return Err(ParseError::new("unclosed interpolation slot", slot_start));
        };

        let slot_end = slot_start + rel_close;
        let slot_raw = &self.input[slot_start..slot_end];
        self.pos = slot_end + 1;

        let mut sub = Parser::with_mode_extensions_and_extra_defs(
            slot_raw,
            ParserMode::Yq,
            self.jq_extensions,
            &self.shadowable_defs,
        );
        sub.interp_depth = self.interp_depth + 1;
        sub.expr_depth = self.expr_depth + 1;
        sub.spell_tilde_keys = self.spell_tilde_keys;
        sub.yq_key_context_seq = self.yq_key_context_seq;
        sub.yq_min_max_hoists = self.yq_min_max_hoists.as_ref().map(|_| Vec::new());

        sub.skip_ws();
        let parsed = if sub.is_eof() {
            // yq v4.53.3: an empty or whitespace/comment-only slot (`"\()"`, `"\(   )"`,
            // `"\(# c\n)"`) evaluates as the empty expression, i.e. `.` (`Identity`).
            Ok(Expr::Identity)
        } else {
            let result = sub.parse_expr().and_then(|expr| {
                sub.skip_ws();
                if sub.is_eof() {
                    Ok(expr)
                } else {
                    Err(ParseError::new(
                        format!("unexpected character '{}'", sub.peek().unwrap()),
                        sub.pos,
                    ))
                }
            });
            sub.finish_all(result).map_err(first_error)
        };
        self.yq_key_context_seq = sub.yq_key_context_seq;

        let slot_expr = match parsed {
            Ok(expr) => {
                if let Some(hoists) = &mut self.yq_min_max_hoists {
                    let inner = sub.yq_min_max_hoists.into_iter().flatten();
                    hoists.extend(inner.map(|at| at + slot_start));
                }
                self.call_sites
                    .extend(sub.call_sites.into_iter().map(|mut s| {
                        s.offset += slot_start;
                        s
                    }));
                self.var_sites
                    .extend(sub.var_sites.into_iter().map(|mut s| {
                        s.offset += slot_start;
                        s
                    }));
                self.break_sites
                    .extend(sub.break_sites.into_iter().map(|mut s| {
                        s.offset += slot_start;
                        s
                    }));
                self.def_sites
                    .extend(sub.def_sites.into_iter().map(|mut s| {
                        s.offset += slot_start;
                        s.end += slot_start;
                        s
                    }));
                // #6092: yq writes a mapping or sequence into a string as its YAML text, in
                // the style the node was written in, which is what its `to_string` makes
                // (`I {an: apple}`), where jq's interpolation is `tostring`'s JSON text. A
                // scalar reads the same either way. Spelled as the pipe the format prefix
                // makes (`@base64 "\(.)"`), so the slot's cursor reaches `to_string` and
                // its flow style is seen; yq has no format-prefixed string to clash with.
                Expr::Pipe(vec![expr, Expr::Builtin(Builtin::ToString)].into())
            }
            Err(err) => Expr::Error(Some(Box::new(Expr::Literal(Literal::String(
                err.message.into(),
            ))))),
        };
        parts.push(StringPart::Expr(Box::new(slot_expr)));
        Ok(())
    }

    /// The quoted step of a dotted path, `."key"`, as jq's grammar reads it: `Term '.' String`, an
    /// index by that string. A string with no interpolation names a field; one with `\(...)` indexes
    /// by the computed string, as `.["a\(1)"]` does (#6053). yq reads the text raw, so only jq mode
    /// can compute one.
    fn parse_path_step(&mut self) -> Result<PathStep, ParseError> {
        if self.mode == ParserMode::Jq {
            return Ok(match self.parse_string_or_interpolation()? {
                Expr::Literal(Literal::String(name)) => PathStep::Field(name.to_string()),
                computed => PathStep::Computed(self.finish_string(computed, None)),
            });
        }
        self.parse_path_step_name().map(PathStep::Field)
    }

    /// The quoted step after a `.`, if one is at the cursor: a string (see [`Self::parse_path_step`])
    /// or, in jq mode, a format-prefixed one (#7456). jq's `String` production is `FORMAT
    /// QQSTRING_START ...` as well as `QQSTRING_START ...`, so `.@base64 "x"` is `.["x"]` (a format
    /// never runs on a string with no interpolation) and `.@base64 "\(1)"` is `.["MQ=="]`.
    /// `None`, with the cursor where it was, for anything else, so the caller reads a field name or
    /// reports the stray `@`. Out of line: both callers are on the recursive descent's spine.
    #[inline(never)]
    fn parse_quoted_path_step(&mut self) -> Result<Option<PathStep>, ParseError> {
        match self.peek() {
            Some('"') => self.parse_path_step().map(Some),
            // `try_parse_interpolated_key` declines in yq mode, whose lexer rejects a format
            // followed by a string (#3316), and leaves the cursor alone before anything else.
            Some('@') => Ok(self.try_parse_interpolated_key()?.map(|key| match key {
                Expr::Literal(Literal::String(name)) => PathStep::Field(name.into_string()),
                computed => PathStep::Computed(computed),
            })),
            _ => Ok(None),
        }
    }

    /// The quoted name of a dotted path step, `."key"`, in yq mode (#4916; jq mode goes through
    /// [`Self::parse_path_step`]). yq reads the text between the quotes **raw**, escapes included, up
    /// to the next `"`: `.x."a\tb"` selects the key `a\tb` (a backslash and a `t`), where `.x["a\tb"]`
    /// selects the one with a TAB, and `."a\"` is the key `a\` (live against the pinned v4.53.3).
    fn parse_path_step_name(&mut self) -> Result<String, ParseError> {
        debug_assert_eq!(
            self.mode,
            ParserMode::Yq,
            "jq mode reads a step with parse_path_step"
        );
        // A quoted step is a string literal to yq's lexer too (#5452).
        if self.interp_depth > 0 {
            self.reject_unless_jq_extensions("string literal inside \\(...)")?;
        }
        self.expect('"')?;
        let mut name = String::new();
        loop {
            match self.next() {
                None => return Err(ParseError::new("unterminated string", self.pos)),
                // An empty name is not stripped of its quotes: yq's key is the two characters
                // `""` (`.""` reads it and `.x."" = 9` creates it), where `."a"` is the key `a`
                // (#6699, live against the pinned v4.53.3).
                Some('"') if name.is_empty() => return Ok("\"\"".to_string()),
                Some('"') => return Ok(name),
                // yq's path-element token takes the opening quote and stops at the first space
                // (`\.[^ ;...]+`, #4237), so `."a b"` is `."a` and the rest `b"` that no rule
                // takes: the lexer error. Every other character is inside the token, a tab and a
                // newline included (#6699).
                Some(' ') => return Err(self.invalid_input_text_after_spaces()),
                Some(c) => name.push(c),
            }
        }
    }

    /// yq's `lexer: invalid input text "..."` for what follows the spaces at the cursor (the one
    /// space just read, and any more), cut and quoted as [`yq_invalid_input_text`] does.
    fn invalid_input_text_after_spaces(&mut self) -> ParseError {
        let at = self.pos;
        while self.peek() == Some(' ') {
            self.next();
        }
        let mut error = yq_invalid_input_text(self.input, self.pos);
        error.position = at;
        error
    }

    /// Where the run of escapes that starts at `start` ends: jq's lexer reads a string literal's
    /// escapes a run at a time, `(\\[^u(]|\\u[a-zA-Z0-9]{0,4})+` (a `\(` starts an interpolation, not an
    /// escape), and hands each run to its JSON decoder as the string `"<run>"` (#7445).
    fn escape_run_end(&self, start: usize) -> usize {
        let bytes = self.input.as_bytes();
        let mut at = start;
        while bytes.get(at) == Some(&b'\\') {
            match self.input[at + 1..].chars().next() {
                None | Some('(') => break,
                Some('u') => {
                    at += 2;
                    let digits = bytes[at..]
                        .iter()
                        .take(4)
                        .take_while(|byte| byte.is_ascii_alphanumeric())
                        .count();
                    at += digits;
                }
                Some(other) => at += 1 + other.len_utf8(),
            }
        }
        at
    }

    /// A string literal's bad escape, in jq mode: jq 1.7.1 and 1.8.2 print the message of their JSON
    /// decoder for the run of escapes it sits in, `Invalid escape at line 1, column 4 (while parsing
    /// '"\q"')`, not a lexer message of their own (#7445). The run is skipped and the parse goes on,
    /// as jq's does: every bad run is an error of its own, reported with the others by
    /// [`Self::finish_all`] (`"\q\(1)\q"` is two). `error` is the wording used when the decoder's port
    /// reads the run as valid, which it does not for a run this parser refused.
    fn fail_escape_run(&mut self, start: usize, error: ParseError) {
        let end = self.escape_run_end(start);
        let text = format!("\"{}\"", &self.input[start..end]);
        let message = match super::parse_message::jq_parse_message(text.as_bytes()) {
            Some(message) => format!("{message} (while parsing '{text}')"),
            None => error.message,
        };
        self.deferred_key_errors
            .entry(start)
            .or_insert_with(|| ParseError::new(message, start));
        // Past the escape that failed at least: a `\(` where no interpolation is read (an object
        // key's string) ends the run before it, and the parse must still move on.
        self.pos = end.max(self.pos);
    }

    /// Parse a simple string literal (for object keys, etc.)
    fn parse_string_literal(&mut self) -> Result<String, ParseError> {
        self.expect('"')?;
        let mut result = String::new();

        // Where the run of escapes the parse is in began (#7445): see `fail_escape_run`.
        let mut escape_run: Option<usize> = None;
        loop {
            match self.peek() {
                None => {
                    return Err(ParseError::new("unterminated string", self.pos));
                }
                Some('"') => {
                    self.next();
                    break;
                }
                Some('\\') => {
                    let backslash_at = self.pos;
                    self.next();
                    // #4916: see `parse_string_or_interpolation`.
                    if self.mode == ParserMode::Yq {
                        if let Some(c) = self.peek() {
                            self.next();
                            push_yq_string_escape(&mut result, c);
                            continue;
                        }
                    }
                    escape_run.get_or_insert(backslash_at);
                    match self.peek() {
                        Some('"') => {
                            self.next();
                            result.push('"');
                        }
                        Some('\\') => {
                            self.next();
                            result.push('\\');
                        }
                        Some('/') => {
                            self.next();
                            result.push('/');
                        }
                        Some('n') => {
                            self.next();
                            result.push('\n');
                        }
                        Some('r') => {
                            self.next();
                            result.push('\r');
                        }
                        Some('t') => {
                            self.next();
                            result.push('\t');
                        }
                        Some('b') => {
                            self.next();
                            result.push('\x08');
                        }
                        Some('f') => {
                            self.next();
                            result.push('\x0C');
                        }
                        Some('u') => {
                            self.next();
                            match self.parse_unicode_escape() {
                                Ok(c) => result.push(c),
                                Err(error) if self.mode == ParserMode::Jq => {
                                    self.fail_escape_run(
                                        escape_run.take().unwrap_or(backslash_at),
                                        error,
                                    );
                                }
                                Err(error) => return Err(error),
                            }
                        }
                        Some(c) => {
                            let error = ParseError::new(
                                format!("invalid escape sequence '\\{c}'"),
                                self.pos,
                            );
                            if self.mode != ParserMode::Jq {
                                return Err(error);
                            }
                            self.fail_escape_run(escape_run.take().unwrap_or(backslash_at), error);
                        }
                        None => {
                            return Err(ParseError::new("unterminated string", self.pos));
                        }
                    }
                }
                Some(c) => {
                    escape_run = None;
                    self.next();
                    result.push(c);
                }
            }
        }

        Ok(result)
    }

    /// Parse a bracket expression: `[0]`, `[]`, `[1:3]`, `["key"]`, `[$k]`, etc.
    /// This is for indexing, NOT array construction.
    ///
    /// Bracket contents parse at comma precedence, matching jq's `'[' Exp ']'`,
    /// so `.[1,2]` is a two-output generator. A key that folds to a constant
    /// becomes [`Expr::Field`] or [`Expr::Index`] (see [`Self::fold_index_key`])
    /// and stays a self-contained chain element; anything else is returned as
    /// [`Bracket::Dynamic`] for the caller to attach a target to.
    fn parse_index_bracket(&mut self) -> Result<Bracket, ParseError> {
        self.expect('[')?;
        self.skip_ws();

        // Empty brackets = iterate
        if self.peek() == Some(']') {
            self.next();
            return Ok(Bracket::Static(Expr::Iterate));
        }

        // Check for slice starting with ':'
        if self.peek() == Some(':') {
            self.next();
            self.skip_ws();

            if self.peek() == Some(']') {
                // jq's grammar has no slice with both bounds absent: `.[:]` is a syntax error in
                // 1.7.1 (`unexpected ']'`), `.[:null]` and `.[null:]` are its spellings (#4407).
                // yq accepts it.
                if self.mode == ParserMode::Jq {
                    return Err(ParseError::new("syntax error, unexpected ']'", self.pos));
                }
                // `[:]` - full slice, returns the whole array as a single value
                self.next();
                return Ok(Bracket::Static(Expr::Slice {
                    start: None,
                    end: None,
                    start_key: None,
                    end_key: None,
                }));
            }

            // `[:n]` - slice from start to n
            let end = self.parse_slice_bound()?;
            self.skip_ws();
            self.expect(']')?;
            return Ok(Self::finish_slice(
                None,
                Some(end),
                self.mode == ParserMode::Yq,
            ));
        }

        // Parse the bracket contents as a full expression. `:` can never be
        // consumed by an expression here — object construction needs `{`, and a
        // namespaced call needs `::` — so it reliably marks a slice.
        let spelled_before = self.spelled_nulls.len();
        let key = self.parse_expr()?;
        self.skip_ws();

        match self.peek() {
            Some(']') => {
                // #8107: yq names a mapping's member by the key's text, and `~` spells the key `~`,
                // not the `null` the literal resolves to, so `.m[~]` names `"~"`, and `.m[Null]`
                // names `"Null"` (#8182). Keep spelled-null brackets as unmarked `Bracket::Dynamic`
                // so writes tell `.m[~]`/`.m[Null]` (bare) apart from `.m["~"]`/`.m["Null"]`
                // (quoted) (#4136).
                if let Some(&spelling) = self.spelled_nulls.get(spelled_before) {
                    if self.mode == ParserMode::Yq && Self::is_null_literal_key(&key) {
                        self.next();
                        return Ok(Bracket::Dynamic {
                            key: Expr::Literal(Literal::String(spelling.into())),
                            optional: false,
                        });
                    }
                }
                self.next();
                // #7999: yq indexes a mapping by a number key's text, so `.m[0x1]` and `.m[01]`
                // name the keys `0x1` and `01`. Folded to `Expr::Index`, the key would be `1`;
                // as a computed key it is the spelled integer, as `0x1 as $x | .[$x]` is.
                if self.mode == ParserMode::Yq && Self::is_spelled_int_key(&key) {
                    return Ok(Bracket::Dynamic {
                        key,
                        optional: false,
                    });
                }
                Ok(match Self::fold_index_key(&key) {
                    // #3374: a wildcard key is a generator over the matching keys. It lists the
                    // keys of its own input, so it is a stage of its own, run on what the bracket
                    // indexes: `.m["a*"]` is `.m | .["a*"]`, as `.m.a*` is. As a computed key of
                    // `.m["a*"]` it would list the keys of the filter's input instead (#9256).
                    Some(Expr::Field(name))
                        if self.mode == ParserMode::Yq && Expr::is_yq_key_pattern(&name) =>
                    {
                        Bracket::Static(Expr::index_by(
                            Expr::Identity,
                            self.bracket_wildcard(&name),
                        ))
                    }
                    // #2126: yq reads `.["k0"]` through `traverseArrayOperator`, not the
                    // `.k0` field traversal, and the two part ways on `null` -- the array
                    // operator turns a `!!null` it indexes into the empty container the key
                    // implies (`{}` for a string key), the field traversal leaves it alone.
                    // Folding the bracket form into `Expr::Field` erases the difference, so a
                    // `del()` argument keeps a string key as the computed key it is.
                    Some(Expr::Field(_)) if self.keep_bracket_keys => Bracket::Dynamic {
                        key,
                        optional: false,
                    },
                    Some(folded) => Bracket::Static(folded),
                    // #9270: yq matches each pattern of a list of keys too, and lists the keys
                    // of what the bracket indexes, so the list is a stage of its own, as above.
                    None => match self.wildcard_key_list(&key) {
                        Some(keys) => Bracket::Static(Expr::index_by(Expr::Identity, keys)),
                        None => Bracket::Dynamic {
                            key,
                            optional: false,
                        },
                    },
                })
            }
            Some(':') => {
                // `[n:]` or `[n:m]` - slice.
                self.next();
                self.skip_ws();

                if self.peek() == Some(']') {
                    // `[n:]` - slice from n to end
                    self.next();
                    Ok(Self::finish_slice(
                        Some(key),
                        None,
                        self.mode == ParserMode::Yq,
                    ))
                } else {
                    // `[n:m]` - slice from n to m
                    let second = self.parse_slice_bound()?;
                    self.skip_ws();
                    self.expect(']')?;
                    Ok(Self::finish_slice(
                        Some(key),
                        Some(second),
                        self.mode == ParserMode::Yq,
                    ))
                }
            }
            Some(c) => Err(ParseError::new(
                format!("expected ']' or ':', found '{c}'"),
                self.pos,
            )),
            None => Err(ParseError::new(
                "expected ']' or ':', found end of input",
                self.pos,
            )),
        }
    }

    /// Decide whether a slice's bounds are both constant (the existing
    /// [`Expr::Slice`] fast path) or need runtime
    /// evaluation ([`Expr::SliceExpr`], attached to a target by the caller —
    /// see [`Bracket::DynamicSlice`]). Each bound folds independently, so
    /// `.[1:.k]` (one literal, one dynamic) still becomes dynamic.
    ///
    /// #1326: a bound also carries its own `NumberKey` through
    /// [`Self::fold_slice_bound`] when it's float-spelled, into
    /// [`Expr::Slice`]'s own `start_key`/`end_key` -- each bound
    /// independently, the same rule [`Self::fold_index_key`] applies to an
    /// index's own `key` (#1088).
    ///
    /// #3415: in yq mode a float-*spelled* bound (`1.0`, `1e0`, `-1.0`) does
    /// not fold: real yq hands its text to `strconv.ParseInt` at evaluation
    /// time and refuses it, so it stays a runtime bound where the pull
    /// helpers can raise (an unreached branch must not).
    ///
    /// #8424: in jq mode a literal `null` bound (`.[null:2]`, `.[(null):2]`) is an absent one. jq's
    /// grammar compiles an absent bound as the constant `null` (`.[:2]` is `.[null:2]` there), so
    /// the two spellings are one program, `path` and every update included. Left as a runtime
    /// bound, it made the slice a dynamic path target, and a program holding one anywhere ran on
    /// the path-mode interpreter instead of the shipped route.
    fn finish_slice(start: Option<Expr>, end: Option<Expr>, yq: bool) -> Bracket {
        let absent = |bound: Option<Expr>| bound.filter(|b| yq || !Self::is_null_literal_key(b));
        let (start, end) = (absent(start), absent(end));
        let fold = |bound: &Expr| {
            Self::fold_slice_bound(bound)
                .filter(|(_, key)| !(yq && key.is_some()))
                .or_else(|| yq.then(|| Self::yq_string_slice_bound(bound)).flatten())
        };
        let start_folded = start.as_ref().and_then(fold);
        let end_folded = end.as_ref().and_then(fold);
        let start_dynamic = start.is_some() && start_folded.is_none();
        let end_dynamic = end.is_some() && end_folded.is_none();
        if start_dynamic || end_dynamic {
            Bracket::DynamicSlice {
                start,
                end,
                optional: false,
            }
        } else {
            let (start_i64, start_key) = start_folded.unzip();
            let (end_i64, end_key) = end_folded.unzip();
            Bracket::Static(Expr::Slice {
                start: start_i64,
                end: end_i64,
                // A *literal* bound can only ever be a number (#1326's
                // float spelling); `SliceBoundKey::Raw` exists for a
                // computed bound the resolver carried verbatim over a null
                // target (#2853), which the parser never produces.
                start_key: start_key.flatten().map(SliceBoundKey::Number),
                end_key: end_key.flatten().map(SliceBoundKey::Number),
            })
        }
    }

    /// Resolve a pattern-key expression to a compile-time constant when jq's
    /// own `constant_fold` would (#3018), or `None` when jq leaves the key as
    /// a runtime expression.
    ///
    /// This mirrors jq 1.7.1's `constant_fold` + `block_is_const`:
    /// - a literal (`null`, a bool, a string, or a *non-negative* number -- a
    ///   leading `-` is jq's always-computed unary-negate *call*, never a
    ///   `LOADK` const, so `(-1)` evaluates at runtime while `(5-10)` folds;
    ///   the negative-literal split above is exactly why the sweet-spot `-123`
    ///   is stored as one token and still must not fold);
    /// - a parenthesized expression (recursed into);
    /// - the ten `constant_fold` binops ([`Expr::Arithmetic`]'s `+ - * / %`,
    ///   [`Expr::Compare`]) on two foldable operands, evaluated with the
    ///   mode's own operator semantics so a folded value agrees with what
    ///   runtime would compute. A binop that errors (zero divisor, `"a" + 1`)
    ///   yields `None`: jq compiles those to a runtime `ERROR` instruction,
    ///   the same observable the evaluator already produces;
    /// - an all-const array or object literal (including `[]`/`{}`), with the
    ///   same restriction jq's object fold has -- a computed-key entry (`Expr`
    ///   key), even one that would itself fold to a string, makes the whole
    ///   object non-const (`SUBEXP` key blocks are never `PUSHK_UNDER`);
    /// - a `def` whose name no call in `then` references, folded from `then`
    ///   -- the `block_bind_referenced` def-drop. The reference scan
    ///   over-approximates (a mention inside a nested `def` body), and that
    ///   direction only refuses a fold jq would have made, never a compile
    ///   error jq wouldn't.
    ///
    /// A folded *string* is deliberately not used to rewrite the key: the
    /// runtime evaluates the same expression to the same string, and
    /// `{("a"): $x}` destructures identically either way (a missing field
    /// binds `$x = null`, exactly like a plain string key). Only the
    /// non-string classification is decided here, at the same gate jq's
    /// `check_object_key` applies.
    fn const_fold_pattern_key<S: EvalSemantics>(expr: &Expr) -> Option<OwnedValue> {
        match expr {
            Expr::Literal(lit) => Self::const_fold_pattern_key_literal(lit),
            Expr::Paren(inner) => Self::const_fold_pattern_key::<S>(inner),
            Expr::Arithmetic {
                op, left, right, ..
            } => {
                let (Some(l), Some(r)) = (
                    Self::const_fold_pattern_key::<S>(left),
                    Self::const_fold_pattern_key::<S>(right),
                ) else {
                    return None;
                };
                arith_combine::<S>(*op, l, r).ok()
            }
            Expr::Compare { op, left, right } => {
                let (Some(l), Some(r)) = (
                    Self::const_fold_pattern_key::<S>(left),
                    Self::const_fold_pattern_key::<S>(right),
                ) else {
                    return None;
                };
                // The runtime's own answer, `try_compare_op`: yq's text equality, its null rule,
                // its time comparison (#5651) and its refusals (#5631) are not repeated here. A
                // pair yq refuses is not folded, so the runtime raises it.
                try_compare_op::<S>(*op, &l, &r).ok().map(OwnedValue::Bool)
            }
            Expr::Array(inner) => match inner.as_ref() {
                Expr::Comma(items) => {
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        out.push(Self::const_fold_pattern_key::<S>(item)?);
                    }
                    Some(OwnedValue::array_from(out))
                }
                single => {
                    let v = Self::const_fold_pattern_key::<S>(single)?;
                    Some(OwnedValue::array_from(vec![v]))
                }
            },
            Expr::Object(entries) => {
                let mut out = Vec::with_capacity(entries.len());
                for entry in entries {
                    let ObjectKey::Literal(key) = &entry.key else {
                        return None;
                    };
                    let value = Self::const_fold_pattern_key::<S>(&entry.value)?;
                    out.push((key.clone(), value));
                }
                Some(OwnedValue::object_from(out))
            }
            Expr::FuncDef { name, then, .. } => {
                let referenced = any_subexpr(
                    then,
                    &mut |e| matches!(e, Expr::FuncCall { name: called, .. } if called == name),
                );
                if referenced {
                    return None;
                }
                Self::const_fold_pattern_key::<S>(then)
            }
            // #5501: `block_join` of a const with a no-op block is still one const, so jq
            // folds `1|.`, `.|1` and `1|.|.` alike; two consts (`1|2`) are two instructions
            // and stay a runtime expression, as does a pipe of nothing but identities.
            Expr::Pipe(stages) => {
                let mut folded = None;
                for stage in stages {
                    if Self::is_noop_block(stage) {
                        continue;
                    }
                    if folded.is_some() {
                        return None;
                    }
                    folded = Some(Self::const_fold_pattern_key::<S>(stage)?);
                }
                folded
            }
            _ => None,
        }
    }

    /// The parse's result with the `check_object_key` errors it recorded (#5510): jq reports
    /// them all, then whatever ended the parse, and counts each.
    ///
    /// A program that parsed with none is returned as it was. With some, it does not compile,
    /// and its errors are the recorded ones in source order followed by the error that stopped
    /// the parse, if one did. The error is a `Vec` here and not a field of [`ParseError`]
    /// because that type is returned by value from every level of the recursive-descent parser:
    /// growing it grew every frame and overflowed the stack in
    /// `write_shape_gate_is_not_exponential_in_def_nesting_2091`.
    fn finish_all<T>(&mut self, result: Result<T, ParseError>) -> Result<T, Vec<ParseError>> {
        let result = match result {
            Err(stopped) if self.mode == ParserMode::Yq => Err(yq_lexer_error_first(
                self.input,
                stopped,
                self.jq_extensions,
            )),
            other => other,
        };
        if self.deferred_key_errors.is_empty() {
            return result.map_err(|error| vec![error]);
        }
        let mut errors: Vec<ParseError> = core::mem::take(&mut self.deferred_key_errors)
            .into_values()
            .collect();
        if let Err(stopped) = result {
            // #7716: a syntax error bison meets within three tokens of a recovery is not reported.
            if stopped.position >= self.recovery_quiet_until || ends_the_parse(&stopped) {
                errors.push(stopped);
            }
        }
        Err(errors)
    }

    /// jq's `check_object_key` (#3018, #5501): the compile error for an object or pattern key
    /// that [`Self::const_fold_pattern_key`] reduces to something other than a string, or
    /// `None` for a string or a key left to run time.
    fn constant_key_error<S: EvalSemantics>(
        key_expr: &Expr,
        key_start: usize,
    ) -> Option<ParseError> {
        let value = Self::const_fold_pattern_key::<S>(key_expr)?;
        if matches!(value, OwnedValue::String(_)) {
            return None;
        }
        Some(ParseError::new(
            EvalError::cannot_use_as_object_key(&value).message,
            key_start,
        ))
    }

    /// Whether jq compiles `expr` to an empty block (`.`, however parenthesised).
    fn is_noop_block(expr: &Expr) -> bool {
        match expr {
            Expr::Identity => true,
            Expr::Paren(inner) => Self::is_noop_block(inner),
            _ => false,
        }
    }

    /// A [`Literal`]'s const-fold: `null`, a bool, a string, or a
    /// *non-negative* number (see the negative-literal rule in
    /// [`Self::const_fold_pattern_key`]). `NumberLiteral` is discriminated by
    /// its source text so `-0` stays a runtime key alongside every other
    /// `-`-led token.
    fn const_fold_pattern_key_literal(lit: &Literal) -> Option<OwnedValue> {
        match lit {
            Literal::Null => Some(OwnedValue::Null),
            Literal::Bool(b) => Some(OwnedValue::Bool(*b)),
            Literal::String(s) => Some(OwnedValue::String(s.clone())),
            Literal::Int(n) if *n >= 0 => Some(OwnedValue::Int(*n)),
            Literal::Float(f) if !f.is_sign_negative() => Some(OwnedValue::Float(*f)),
            Literal::NumberLiteral(repr, text) if !text.starts_with('-') => {
                Some(OwnedValue::NumberLiteral(*repr, text.clone().into()))
            }
            _ => None,
        }
    }

    /// Fold a constant bracket key into the static chain element it denotes.
    ///
    /// This is what keeps `.foo.bar[0]` on exactly the AST it has always had:
    /// only a genuinely computed key becomes an [`Expr::IndexExpr`]. `null`,
    /// `true` and `{}` deliberately do *not* fold — they must reach the
    /// evaluator so the error is jq's runtime `Cannot index …`, not a parse
    /// error (issue #360).
    fn fold_index_key(key: &Expr) -> Option<Expr> {
        match key {
            Expr::Paren(inner) => Self::fold_index_key(inner),
            Expr::Literal(Literal::String(s)) => Some(Expr::Field(s.to_string())),
            Expr::Literal(Literal::Int(i)) => Some(Expr::Index { idx: *i, key: None }),
            // Every number written in filter source arrives as
            // `Literal::NumberLiteral` (#1035), so this one arm covers the
            // whole grammar; `Literal::Float`/`Literal::Int` are for
            // internally-synthesized literals, which are spliced into an
            // already-parsed AST and so never reach the parser's own fold.
            //
            // `.[1.0]` is an integer index; `.[1.7]` is not, and must go
            // through the evaluator to truncate the way jq does. The upper
            // bound is a strict `<`, not `<=`: `i64::MAX as f64` rounds *up*
            // to `2^63` (`i64::MAX` isn't exactly representable as `f64`),
            // so a `<=` check let `.[2^63]` through and `as i64` silently
            // saturated it to `i64::MAX` -- one past what was actually
            // written (#1061). `i64::MIN as f64` has no such rounding
            // (`-2^63` is an exact power of two), so the lower bound stays
            // `>=`.
            //
            // #1062: the literal's `NumberRepr` is already parsed and
            // carried on the node itself, so this reads it directly instead
            // of re-running `parse_i64_or_f64` on the source text.
            //
            // #1088: the *set* of keys that fold here is unchanged -- only
            // the variant is. An `Int` repr still folds to a plain
            // [`Expr::Index`], since its own source text renders identically
            // to the `i64` and the hot `.foo.bar[0]` path must not move. A
            // `Float` repr carries its spelling in [`Expr::Index`]'s own
            // `key` instead, because jq echoes it back verbatim:
            // `path(.[2.00])` is `[2.00]` and `path(.[1e10])` is `[1E+10]`.
            // `idx` is the identical `i64` either way.
            // #6049 kept `.[-0]`'s path component the float `-0`, jq 1.7.1's
            // `_negate` of the literal `0`; jq 1.8 negates it to the literal
            // `0` (#7453), which the jq parser already folds `-0` to, so it
            // is the integer index `0` here, as in yq.
            Expr::Literal(Literal::NumberLiteral(repr, text)) => match *repr {
                NumberRepr::Int(i) => Some(Expr::Index { idx: i, key: None }),
                NumberRepr::Float(f)
                    if f.fract() == 0.0 && f >= i64::MIN as f64 && f < i64::MAX as f64 =>
                {
                    Some(Expr::Index {
                        idx: f as i64,
                        key: Some(NumberKey::Literal(f, text.as_str().into())),
                    })
                }
                NumberRepr::Float(_) => None,
            },
            // #1035: a jq-mode negative float/exponent index/slice-bound
            // literal (e.g. `.[-1.0]`) parses as `-1 * <positive literal>`
            // (see `parse_primary_inner`'s negative-literal split), not a
            // bare `Literal` -- see through that specific shape too, or
            // every such key silently loses this fast path and downgrades
            // to a runtime `IndexExpr`/`DynamicSlice`.
            //
            // #1061: negating `fold_index_key(right)`'s own result can
            // overflow `i64` -- not just for the float/exponent spelling of
            // `i64::MIN`'s magnitude (`2^63`, one past `i64::MAX`, so it
            // reaches here rather than folding directly), but for *any*
            // producer of `Expr::index(i64::MIN)`, including a bare
            // `Literal::Int(i64::MIN)` on `right` (reachable from ordinary
            // jq source: `left` need not come from the negative-literal
            // split at all, just any `-1 * <literal>` spelling, and a
            // leading-zero integer like `-01` parses to `Literal::Int(-1)`
            // directly rather than jq's number grammar rejecting it).
            // `checked_neg` covers every such producer uniformly: it falls
            // through to `None` (a runtime `IndexExpr`, which computes the
            // same value correctly via ordinary float arithmetic) instead
            // of panicking in a debug build or silently wrapping in release.
            Expr::Arithmetic {
                op: ArithOp::Mul(_),
                left,
                right,
                ..
            } if matches!(**left, Expr::Literal(Literal::Int(-1))) => {
                match Self::fold_index_key(right)? {
                    // #3044: an `Int`-sourced fold (`key: None`, per the
                    // doc comment below) whose magnitude is past
                    // `jq_int_within_exact_f64_range` must NOT fold here --
                    // `arith_mul` rounds this exact AST shape at eval time,
                    // so folding straight to an exact `Expr::Index` would
                    // keep the unrounded value and reopen the divergence
                    // #3044 closed for every other spelling. Falling
                    // through to `None` routes to the runtime `IndexExpr`/
                    // `DynamicSlice` path instead, which evaluates the
                    // `Mul` node normally and picks up the rounding.
                    //
                    // #3075: the negative-literal-*token* producer of this
                    // exact `-1 * <Int literal>` shape no longer reaches
                    // here at all -- it now folds straight to a bare
                    // `Literal::Float` at parse time (`parse_primary_inner`),
                    // which has no arm in this function and falls through
                    // to `None` on its own, further up. Only the *other*
                    // producers `#1061`'s comment above already names --
                    // an explicit user-written `-1 * <int-literal>`
                    // expression, or a leading-zero integer like `-01` --
                    // still reach this specific guard for an out-of-range
                    // `Int`, so it stays live and necessary for those.
                    // `key: Some(..)` (a `Float`-sourced fold) is
                    // deliberately untouched: its own >17-significant-digit
                    // rounding gap is #2936, pre-existing and out of this
                    // fix's scope.
                    Expr::Index { idx, key: None }
                        if !crate::jq::eval::jq_int_within_exact_f64_range(idx) =>
                    {
                        None
                    }
                    Expr::Index { idx, key } => idx.checked_neg().map(|idx| Expr::Index {
                        idx,
                        // #1088: negation is exactly the operation that
                        // destroys jq's number-literal preservation, so a
                        // key that got this far drops to a bare `f64` --
                        // which is *why* `path(.[-1.0])` is `[-1]` while
                        // `path(.[1.0])` is `[1.0]`. Nothing index-specific
                        // is happening; `jq -n '-1.0'` already prints `-1`.
                        // See [`NumberKey`]'s own doc comment.
                        //
                        // A key-*less* index stays key-less: `map` leaves
                        // `None` alone rather than synthesizing a spelling
                        // for a plain `.[-1]`. Keeping those two directions
                        // distinct is the whole content of this arm.
                        //
                        // Negating the truncated `idx` and truncating the
                        // negated value agree, because the truncation is
                        // toward zero.
                        key: key.map(|k| NumberKey::Float(-k.value())),
                    }),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether a bracket key is an integer literal whose text is not its decimal value: yq's hex
    /// `0x1` (#7615) or a yq-mode `01`, `-01`, `00` (#7999), seen through parens.
    ///
    /// yq indexes a mapping by the key's text and a sequence by its value, so such a key must not
    /// fold to [`Expr::Index`], which keeps only the value. A canonical `1` still folds: the text
    /// and the value name the same key. Only the yq parser keeps such a spelling.
    fn is_spelled_int_key(key: &Expr) -> bool {
        Expr::spelled_int_key(key).is_some()
    }

    /// Whether a bracket key is the null literal, seen through parens: yq's (#8107), or a jq slice
    /// bound, which [`Self::finish_slice`] reads as absent (#8424). A yq key took one null token,
    /// so it is spelled other than `null` (`~`, `Null`) exactly when it took one of
    /// [`Self::spelled_nulls`].
    fn is_null_literal_key(key: &Expr) -> bool {
        let mut key = key;
        while let Expr::Paren(inner) = key {
            key = inner;
        }
        matches!(key, Expr::Literal(Literal::Null))
    }

    /// Fold a slice bound to the `i64` every navigation step uses, seeing
    /// through parens -- and, alongside it, the [`NumberKey`] a
    /// float-spelled bound needs to keep its own spelling in `path()`
    /// output (#1326, following #1088's identical rule for an index's own
    /// `key`).
    ///
    /// [`Self::fold_index_key`] answers both halves at once: the `i64` every
    /// navigation step uses, and the key to preserve alongside it, which is
    /// `None` for an integer-spelled bound. `finish_slice` hands each bound's
    /// key straight to [`Expr::Slice`]'s matching field.
    fn fold_slice_bound(key: &Expr) -> Option<(i64, Option<NumberKey>)> {
        match Self::fold_index_key(key)? {
            Expr::Index { idx, key } => Some((idx, key)),
            _ => None,
        }
    }

    /// A literal string slice bound yq reads as an integer, in yq mode (#8444): yq hands a bound's
    /// text to its `parseInt` whatever the node's tag, so `.a["1":]` is `.a[1:]` and takes its
    /// static route (the alias, comment and anchor rules of the literal slice included). A string
    /// `parseInt` refuses (`"x"`, `"1.5"`) stays a runtime bound, which raises when it is reached.
    fn yq_string_slice_bound(bound: &Expr) -> Option<(i64, Option<NumberKey>)> {
        let mut bound = bound;
        while let Expr::Paren(inner) = bound {
            bound = inner;
        }
        match bound {
            Expr::Literal(Literal::String(text)) => Some((yq_parse_int64(text)?, None)),
            _ => None,
        }
    }

    /// Parse one slice bound.
    ///
    /// Both bounds go through here so they accept the same spellings. Parsing
    /// only the *first* as an expression would let `.[(1):3]` compile while
    /// `.[1:(3)]` did not — an asymmetry with no grammar behind it. The
    /// caller (`Self::finish_slice`) decides whether the parsed expression
    /// folds to a literal or needs runtime evaluation.
    fn parse_slice_bound(&mut self) -> Result<Expr, ParseError> {
        self.parse_expr()
    }

    /// Whether a parsed bracket is a slice (`[a:b]`), optional marker included.
    fn bracket_is_slice(bracket: &Bracket) -> bool {
        match bracket {
            Bracket::DynamicSlice { .. } => true,
            Bracket::Static(Expr::Slice { .. }) => true,
            Bracket::Static(Expr::Optional(inner)) => matches!(**inner, Expr::Slice { .. }),
            _ => false,
        }
    }

    /// Parse an index bracket and check for optional marker.
    ///
    /// `traversal` is the name yq's lexer gives the traversal it inserts before the `[`, which
    /// takes what stands before the bracket as its left side (#8048): `TRAVERSE_ARRAY` after a bare
    /// `.`, nothing after any other value.
    fn parse_index_bracket_with_optional(
        &mut self,
        traversal: &'static str,
    ) -> Result<Bracket, ParseError> {
        let claimed = self.claim_yq_minus_owner(YqMinusOwner::Named(traversal));
        let bracket = self.parse_index_bracket();
        self.release_yq_minus_owner(claimed);
        let bracket = bracket?;
        let bracket_end = self.pos;
        self.skip_ws();
        if self.mode == ParserMode::Yq
            && !self.jq_extensions
            && self.pos > bracket_end
            && self.peek() == Some('?')
        {
            return Err(ParseError::new("unexpected '?' after whitespace", self.pos));
        }
        if self.at_postfix_question() {
            self.next();
            Ok(match bracket {
                Bracket::Static(expr) => Bracket::Static(Expr::Optional(expr.into())),
                Bracket::Dynamic { key, .. } => Bracket::Dynamic {
                    key,
                    optional: true,
                },
                Bracket::DynamicSlice { start, end, .. } => Bracket::DynamicSlice {
                    start,
                    end,
                    optional: true,
                },
            })
        } else {
            Ok(bracket)
        }
    }

    /// Parse array construction: `[expr]` or `[expr, expr, ...]`
    fn parse_array_construction(&mut self) -> Result<Expr, ParseError> {
        self.expect('[')?;
        self.skip_ws();

        // Empty array
        if self.peek() == Some(']') {
            self.next();
            // Empty array is constructed from identity with no iteration
            return Ok(Expr::Array(Box::new(Expr::Comma(vec![]))));
        }

        // Parse the inner expression (which may be a comma expression)
        let inner = self.parse_expr()?;
        self.skip_ws();
        self.expect(']')?;

        Ok(Expr::Array(Box::new(inner)))
    }

    /// Parse object construction: `{key: value, ...}`
    /// The shared "peek past `$name`" lookahead behind both `{$a}`/
    /// `{$a: expr}` (`parse_object_construction`, below, #2724) and
    /// `{$a}`/`{$a: Pattern}` (`parse_pattern_inner`, #1139/#1204): both
    /// need to look one token past a `$`-led name to tell the bare-
    /// shorthand and explicit-colon forms apart before committing to
    /// either desugaring, and previously each site hand-rolled its own
    /// copy of exactly that lookahead -- the same "duplicated predicates
    /// diverge silently" shape #2728 found for identifier-start rules.
    /// The `$` must already be the current character; consumes the `$`
    /// and the name, but deliberately does NOT consume a following `:`
    /// even when present, since what follows it differs completely
    /// between the two call sites (an `Expr` vs a `Pattern`). Returns the
    /// name, the 1-based source line the `$` itself started on (only
    /// object-construction's `$__loc__` case uses it), and whether a `:`
    /// follows.
    /// #3029: `$__loc__` cannot be used as a *binding* name in jq. It is
    /// lexed as its own pseudo-variable token, not `'$' IDENT`, so every
    /// binding production is a syntax error in jq 1.7.1 (confirmed live:
    /// `def h($__loc__): 1; h(1)` → `syntax error, unexpected $__loc__,
    /// expecting IDENT or BINDING`, `1 as $__loc__ | $__loc__` → `syntax
    /// error, unexpected $__loc__, expecting BINDING or '[' or '{'`, and the
    /// `{$__loc__}`/`{$__loc__: Pattern}` shorthand forms report a bare
    /// `unexpected $__loc__` with no expecting list -- all exit 3). Real yq
    /// v4.53.3 instead accepts it as an ordinary binding (`1 as $__loc__ |
    /// 2` → `2`, confirmed live), so the reject is gated to jq mode. Under
    /// `--jq-extensions` yq mode keeps accepting the binding (the flag only
    /// adds, as for #5591's reserved words): a reference there parses as the
    /// location, and the resolver turns one inside a binding of the name back
    /// into that variable (`resolve.rs`, as for `$ENV`; #7997).
    ///
    /// One definition for every binding site (a `def` `$`-param, the primary
    /// `$var` pattern, and the object-pattern shorthand) is deliberate: the
    /// "duplicated predicates diverge silently" lesson of #106/#2728. Sites
    /// that take a name in *value* position (`{$__loc__}` construction, the
    /// primary `$var` dispatch) must not go through `dollar_var_expr`'s own
    /// competing rule un-annotated; this helper is only for binders.
    ///
    /// `expecting` is jq's bison lookahead list for that specific production
    /// (`None` for the shorthand forms); `sigil_offset` is the byte position
    /// of the `$` that started the name, so the error points at the sigil the
    /// way jq's column does rather than at a byte already past it.
    ///
    /// The `IDENT` sites share [`Self::reject_reserved_word_as_name`], the same one definition
    /// for a name that is not a binder.
    fn reject_loc_as_binding_name(
        &self,
        name: &str,
        expecting: Option<&str>,
        sigil_offset: usize,
    ) -> Result<(), ParseError> {
        if self.mode == ParserMode::Jq && name == "__loc__" {
            let message = match expecting {
                Some(expecting) => {
                    format!("syntax error, unexpected $__loc__, expecting {expecting}")
                }
                None => "syntax error, unexpected $__loc__".to_string(),
            };
            return Err(ParseError::new(message, sigil_offset));
        }
        Ok(())
    }

    /// The name after `def`, for both of the parsers that read a definition (`parse_def_expr` in an
    /// expression, `parse_func_def_parts` in a module body): one definition, so a word one
    /// refuses is a word the other refuses (#5591). The name is an identifier, and in jq mode also
    /// `ns::name` (any number of `::` parts), which jq's lexer reads as one `IDENT` token, so
    /// `def a::b: 1; a::b` is `1` (#5590); a reserved word followed by `::` is not a reserved word.
    fn parse_def_name(&mut self) -> Result<String, ParseError> {
        let offset = self.pos;
        let name = self.parse_qualified_ident()?;
        self.reject_reserved_word_as_name(&name, "IDENT", offset)?;
        Ok(name)
    }

    /// A `def` name, a bare `def` parameter or an `import … as` namespace that is one of jq's
    /// reserved words (#5591): jq's grammar wants an `IDENT` there and its lexer has already
    /// turned the word into a keyword token. jq mode only; a `$name` is a different token and
    /// takes any word. `expecting` is jq's lookahead list for that production, and `offset`
    /// the start of the word.
    fn reject_reserved_word_as_name(
        &self,
        name: &str,
        expecting: &str,
        offset: usize,
    ) -> Result<(), ParseError> {
        if self.mode == ParserMode::Jq && JQ_RESERVED_WORDS.contains(&name) {
            return Err(ParseError::new(
                format!("syntax error, unexpected {name}, expecting {expecting}"),
                offset,
            ));
        }
        Ok(())
    }

    /// An identifier, and in jq mode also `ns::name` (any number of `::` parts), which jq's lexer
    /// reads as one token: `IDENT` for a function name, `BINDING` after a `$` (#5295, #5590).
    /// The `::` takes no whitespace, and one not followed by an identifier is left for the caller
    /// to reject.
    fn parse_qualified_ident(&mut self) -> Result<String, ParseError> {
        let mut name = self.parse_ident()?;
        if self.mode == ParserMode::Jq {
            while self.peek_str(2) == "::"
                && self.input[self.pos + 2..]
                    .chars()
                    .next()
                    .is_some_and(is_ident_start_char)
            {
                self.pos += 2;
                name.push_str("::");
                name.push_str(&self.parse_ident()?);
            }
        }
        Ok(name)
    }

    /// The name after a `$`; in jq mode `$a::b` is one `BINDING`, which is how a data import
    /// `import "d" as $a;` is also reachable as `$a::a` (#5295).
    fn parse_variable_name(&mut self) -> Result<String, ParseError> {
        self.parse_qualified_ident()
    }

    fn parse_dollar_name(&mut self) -> Result<(String, usize, bool), ParseError> {
        let line = self.current_line();
        self.next();
        let name = self.parse_variable_name()?;
        self.skip_ws();
        let has_colon = self.peek() == Some(':');
        Ok((name, line, has_colon))
    }

    fn parse_object_construction(&mut self) -> Result<Expr, ParseError> {
        self.expect('{')?;
        self.skip_ws();

        let mut entries = Vec::new();
        // #8125: for each yq entry that took a `~` (or another spelled null, #8182), its index and
        // the range of `self.spelled_nulls` its key took.
        let mut tilde_entries: Vec<(usize, Range<usize>)> = Vec::new();
        // #5323: the interpolated shorthand keys that may yield several values, as `(index of
        // the entry, the variable its key output is bound to, the key string)`.
        let mut multi_valued_keys: Vec<(usize, String, Expr)> = Vec::new();

        // Empty object
        if self.peek() == Some('}') {
            self.next();
            return Ok(Expr::Object(entries));
        }

        // #7716: whether the entry follows a `,`: jq's parser recovers from an error in its key or
        // value in the state after the `,`, where a `}` resumes nothing ([`Self::recover_object_entry`]).
        let mut after_comma = false;
        'entries: loop {
            self.skip_ws();
            let entry_start = self.pos;
            let mut resumed: Option<EntryRecovery> = None;

            // #2724: `{$a}` and `{$a: expr}` -- captured here rather than
            // folded into the shorthand check below, because the two
            // forms diverge in what `$name` means: with no `:` it's sugar
            // for `{name: $name}` (`dollar_var_expr` -- same desugaring as
            // the primary `$var` dispatch, so `$__loc__`/`$ENV` still get
            // their own node); with an explicit `:`, `$name` is an
            // ordinary *dynamic-key* expression whose bound value becomes
            // the key (jq 1.7.1 confirmed live: `"x" as $a | {$a: 1}` is
            // `{"x":1}`, not `{"a":1}`) -- and that holds for `$ENV` too
            // (`{$ENV: 1}` parses; it only fails at runtime, "Cannot use
            // object ... as object key", since `$ENV` is an ordinary
            // bound variable in jq's own grammar, just pre-bound to the
            // environment). `$__loc__` alone is different: real jq lexes
            // it as a distinct pseudo-variable token, not a plain `'$'
            // IDENT`, so `{$__loc__: 1}` is a *compile* error there ("may
            // need parentheses around object key expression") -- confirmed
            // live, and confirmed `$ENV` does NOT share that restriction.
            //
            // yq mode is deliberately left untouched here (falls through
            // to the identifier branch below, whose "expected identifier,
            // found '$'" error is unchanged) -- real yq has no such sugar
            // at all; `{$a}` there parses via an unrelated mechanism
            // (`$a` as a bare non-pair COLLECT_OBJECT entry) and silently
            // produces zero output rather than either jq's `{"a":1}` or
            // an error. Reproducing that exactly needs evaluator-level
            // work, not a parser tweak, and is tracked separately (#2783).
            //
            // Returns the shorthand's already-desugared value alongside
            // the key when the `$name` form (no `:`) was taken, since
            // that value is fully known here and the ordinary shorthand
            // check below (`{foo}` means `{foo: .foo}`) doesn't apply to
            // it -- `{$a}` means `{a: $a}`, not `{a: .a}`.
            // #2783: yq's `{...}` is `{ expr : expr , ... }` -- both sides of a
            // pair are ordinary expressions and a bare identifier is not even
            // a token (`yq '{b: 2}'` is a lexer error). `--jq-extensions` keeps
            // the identifier key and `{x}` shorthand, so an identifier start
            // is the only thing that still takes the jq-grammar path there.
            let yq_entry = self.mode == ParserMode::Yq
                && !(self.jq_extensions && self.peek().is_some_and(is_ident_start_char));
            // #4185: a parenthesised run of `key: value` pairs is flattened into the
            // object's own entries.
            let pair_group = if yq_entry && self.peek() == Some('(') {
                self.try_parse_yq_pair_group(true)
            } else {
                None
            };
            if let Some(group) = pair_group {
                for (entry, tildes) in group {
                    if !tildes.is_empty() {
                        tilde_entries.push((entries.len(), tildes));
                    }
                    entries.push(entry);
                }
            } else if yq_entry {
                let (entry, tildes) = self.parse_yq_object_entry_after(after_comma)?;
                if !tildes.is_empty() {
                    tilde_entries.push((entries.len(), tildes));
                }
                entries.push(entry);
            } else {
                // #7716: a syntax error in the entry is one jq's parser may recover from at
                // this object ([`Self::recover_object_entry`]). The block pushes the entry
                // itself and hands out only the error, and the error's handling is out of
                // line, so this frame, which every level of nesting pays, stays as it was.
                let parsed: Result<(), ParseError> = 'entry: {
                    let mut string_key: Option<Expr> = None;
                    let mut constant_key_error: Option<ParseError> = None;
                    let (mut key, dollar_shorthand_value) = if self.peek() == Some('(') {
                        // Dynamic key: (expr)
                        let key_start = self.pos;
                        self.next();
                        let key_expr = entry_try!('entry, self.parse_expr());
                        entry_try!('entry, self.expect(')'));
                        // #5501: jq's `check_object_key` refuses a *constant* non-string key
                        // while compiling (`jq: error: Cannot use number (0) as object key`,
                        // exit 3), before anything runs. yq has no such check -- it stringifies
                        // a number key -- so only jq mode takes it; a computed key still
                        // reaches the evaluator's runtime verdict. The verdict waits for
                        // the `:`: a key with no pair is jq's syntax error first.
                        if self.mode == ParserMode::Jq {
                            constant_key_error =
                                Self::constant_key_error::<JqSemantics>(&key_expr, key_start);
                        }
                        (ObjectKey::Expr(Box::new(key_expr)), None)
                    } else if let Some(key_string) =
                        entry_try!('entry, self.try_parse_interpolated_key())
                    {
                        match key_string {
                            // A format over a string with no interpolation never runs (`@base64
                            // "a"` is `"a"`): an ordinary literal key and its `.a` shorthand.
                            Expr::Literal(Literal::String(name)) => {
                                (ObjectKey::Literal(name.into_string()), None)
                            }
                            // #5298: jq's `String` production, with an interpolation. Its
                            // shorthand (`{"a\(1)"}`) is `{"a1": .["a1"]}`.
                            key_string => {
                                string_key = Some(key_string.clone());
                                (ObjectKey::Expr(Box::new(key_string)), None)
                            }
                        }
                    } else if self.peek() == Some('"') {
                        // String key
                        let s = entry_try!('entry, self.parse_string_literal());
                        (ObjectKey::Literal(s), None)
                    } else if self.mode == ParserMode::Jq && self.peek() == Some('$') {
                        let sigil_offset = self.pos;
                        let (name, line, has_colon) = entry_try!('entry, self.parse_dollar_name());
                        if has_colon {
                            if name == "__loc__" {
                                // jq's lexer reads `$__loc__` as a token of its own, which no key
                                // can start with but the shorthand `{$__loc__}`: the `:` is its
                                // syntax error, then the pair is recovered as for any other key.
                                break 'entry Err(ParseError::new(
                                    "expected '}' after $__loc__, found ':'",
                                    self.pos,
                                ));
                            }
                            let key_value = dollar_var_expr(name, line, self.jq_pseudo_vars());
                            if let Expr::Var(name) = &key_value {
                                self.var_sites.push(VarSite {
                                    name: name.clone(),
                                    offset: sigil_offset,
                                });
                            }
                            (ObjectKey::Expr(Box::new(key_value)), None)
                        } else {
                            let value = dollar_var_expr(name.clone(), line, self.jq_pseudo_vars());
                            if let Expr::Var(name) = &value {
                                self.var_sites.push(VarSite {
                                    name: name.clone(),
                                    offset: sigil_offset,
                                });
                            }
                            (ObjectKey::Literal(name), Some(value))
                        }
                    } else {
                        // Identifier key
                        let name = entry_try!('entry, self.parse_qualified_ident());
                        (ObjectKey::Literal(name), None)
                    };

                    self.skip_ws();

                    // Check for shorthand: `{foo}` means `{foo: .foo}`
                    let value = if let Some(v) = dollar_shorthand_value {
                        v
                    } else if self.peek() == Some(':') {
                        self.next();
                        self.skip_yq_space();
                        self.skip_ws();
                        let value = match self.parse_object_value() {
                            Ok(value) => value,
                            // #7716: jq's parser may recover from it at this object.
                            Err(error) => break 'entry Err(error),
                        };
                        if let Some(error) = constant_key_error {
                            // jq records it and parses on (#5510). Only set in jq mode, above.
                            // It is the pair's action, so it comes after the errors in the
                            // value and is not raised for a pair whose value fails (#7716):
                            // keyed by the value's last byte, as the hint is.
                            self.deferred_key_errors
                                .entry(self.pos - 1)
                                .or_insert(error);
                        }
                        value
                    } else if let Some(key_string) = string_key {
                        // #5298: `{"a\(1)"}` is `{"a\(1)": .["a\(1)"]}`. jq reads the key once and
                        // indexes with that value, so an interpolation that could yield several
                        // pairs each key with its own value; reading the string twice, as this
                        // does, would pair every key with every value. A string that is surely
                        // one value takes the shorthand as written.
                        if is_surely_single_valued(&key_string) {
                            Expr::IndexExpr {
                                target: Box::new(Expr::Identity),
                                key: Box::new(key_string),
                            }
                        } else {
                            // #5323: any other string binds its output once, to a variable the
                            // entry's key and value both read, and the object is rebuilt around
                            // that binding after the loop (`lower_multi_valued_shorthand_keys`).
                            let var = format!("{SHORTHAND_KEY_VAR} {}", self.pos);
                            key = ObjectKey::Expr(Box::new(Expr::Var(var.clone())));
                            multi_valued_keys.push((entries.len(), var.clone(), key_string));
                            Expr::IndexExpr {
                                target: Box::new(Expr::Identity),
                                key: Box::new(Expr::Var(var)),
                            }
                        }
                    } else {
                        // Shorthand: key must be literal identifier
                        match &key {
                            ObjectKey::Literal(name) => Expr::Field(name.clone()),
                            ObjectKey::Expr(_) | ObjectKey::Bare => {
                                break 'entry Err(self.dynamic_key_without_value());
                            }
                        }
                    };

                    entries.push(ObjectEntry { key, value });
                    Ok(())
                };
                if let Err(error) = parsed {
                    resumed = Some(self.object_entry_error(error, entry_start, after_comma)?);
                }
            }
            // The end of the entry: a `,`, the `}`, or a syntax error jq recovers from (#7716).
            loop {
                match resumed.take() {
                    Some(EntryRecovery::Closed) => break 'entries,
                    Some(EntryRecovery::NextEntry) => {
                        after_comma = true;
                        self.skip_ws();
                        if self.peek() == Some('}') {
                            self.next();
                            break 'entries;
                        }
                        continue 'entries;
                    }
                    Some(EntryRecovery::Pair) | None => {}
                }
                self.skip_ws();
                match self.peek() {
                    Some(',') => {
                        self.next();
                        self.skip_ws();
                        after_comma = true;
                        // #2788: jq's object-construction production alone
                        // accepts a trailing comma (`{a:1,}`) -- array
                        // construction and destructuring patterns don't, and
                        // neither does real yq (`',' expects 2 args but there
                        // is 1`), so this is jq-mode only. A doubled comma
                        // (`{a:1,,}`) still re-enters key parsing below and
                        // hits its existing "expected identifier" error --
                        // this only short-circuits the single-trailing-comma
                        // shape.
                        if self.mode == ParserMode::Jq && self.peek() == Some('}') {
                            self.next();
                            break 'entries;
                        }
                        continue 'entries;
                    }
                    Some('}') => {
                        self.next();
                        break 'entries;
                    }
                    Some(c) => resumed = Some(self.object_entry_end_error(c, entry_start)?),
                    None => return Err(self.object_end_of_input()),
                }
            }
        }

        // #4184: collapse two trailing bare entries with the same yq list identity
        // (`[[1,2],[3,4]] as $z | {$z, $z}` is `1 2 3 4`, and `{., .}` is `{.}`).
        if self.mode == ParserMode::Yq && entries.len() >= 2 {
            collapse_yq_bare_object_tail(&mut entries);
        }
        if self.spell_tilde_keys {
            Self::spell_tilde_entries(&mut entries, &tilde_entries, &self.spelled_nulls);
        }
        if multi_valued_keys.is_empty() {
            return Ok(Expr::Object(entries));
        }
        Ok(lower_multi_valued_shorthand_keys(
            entries,
            multi_valued_keys,
        ))
    }

    /// Whether jq's parser, meeting a syntax error at `at` in an entry whose part from `from` it is
    /// reading, recovers from it at the object or pattern (#7716): whether `at` is inside no bracket
    /// opened since `from` that has a recovery rule of its own (`'(' error ')'`, `'[' error ']'`,
    /// `Term '[' error ']'`, and an inner object's). A string or interpolation has none, nor has a
    /// computed key's own `(` at `from` while the key is still open (`MkDictPair: '(' Exp ')' ...`)
    /// or, in a pattern (`pattern`), an array pattern's `[`.
    #[cold]
    #[inline(never)]
    fn recovers_at_entry(&mut self, from: usize, at: usize, pattern: bool) -> bool {
        let mut tokens = self.lexer_at(from);
        let mut outer = tokens.states.len();
        // The key's own `(`, when it is the entry's first token and the error is inside it.
        if self.input[from..].starts_with('(') && at > from {
            let mut key = tokens.clone();
            if key.advance_to(from + 1) >= outer
                && key.states.len() == outer + 1
                && key.advance_to(at) > outer
            {
                tokens = key;
                outer += 1;
            }
        }
        // A bracket open at `from` and closed before `at` is not one the error is inside.
        if tokens.advance_to(at) < outer {
            return false;
        }
        tokens.states[outer..]
            .iter()
            .filter(|&&state| state != b'"' && state != b'i')
            .all(|&state| pattern && state == b'[')
    }

    /// What follows an object construction's entry where a `,` or the `}` should (#7716): a syntax
    /// error, recovered from as jq's parser does. The entry is reduced to the object's own state
    /// by then, where a `}` closes it. Out of line, with the other error paths of
    /// [`Self::parse_object_construction`], so its frame, which every level of nesting pays,
    /// holds none of them.
    #[cold]
    #[inline(never)]
    fn object_entry_end_error(
        &mut self,
        found: char,
        entry_start: usize,
    ) -> Result<EntryRecovery, ParseError> {
        let error = ParseError::new(format!("expected ',' or '}}', found '{found}'"), self.pos);
        self.recover_object_entry(error, entry_start, false, false)
    }

    /// An object construction that the text ends inside, after an entry.
    #[cold]
    #[inline(never)]
    fn object_end_of_input(&self) -> ParseError {
        ParseError::new("expected ',' or '}', found end of input", self.pos)
    }

    /// A computed object key with no `:` and value after it (`{(1)}`).
    #[cold]
    #[inline(never)]
    fn dynamic_key_without_value(&self) -> ParseError {
        ParseError::new("dynamic key requires explicit value", self.pos)
    }

    /// An error in an object construction's entry, recovered from as jq's parser does
    /// ([`Self::recover_object_entry`], #7716), or returned when it cannot be: yq mode, or an
    /// error inside a bracket of the key or value (other than a computed key's own parentheses)
    /// that jq recovers from there ([`Self::recovers_at_entry`]). Out of line, with the other error
    /// paths of [`Self::parse_object_construction`], so its frame, which every level of nesting
    /// pays, holds none of them.
    #[cold]
    #[inline(never)]
    fn object_entry_error(
        &mut self,
        error: ParseError,
        entry_start: usize,
        after_comma: bool,
    ) -> Result<EntryRecovery, ParseError> {
        if self.mode != ParserMode::Jq
            || !self.recovers_at_entry(entry_start, error.position, false)
        {
            return Err(error);
        }
        self.recover_object_entry(error, entry_start, after_comma, false)
    }

    /// jq's lexer at the first token that starts at `at` or after it (#7716), in the state reading
    /// the program from its start leaves it in. It reads on from where the last call left it when
    /// that is not past `at`, which is every call but after a backtrack: the recoveries go forward
    /// through the text, so a program with many errors is lexed once, not once for each.
    fn lexer_at(&mut self, at: usize) -> JqTokens<'a> {
        let mut tokens = match self.recovery_lexer.take() {
            Some(tokens) if tokens.at <= at => tokens,
            _ => JqTokens::new(self.input),
        };
        tokens.advance_to(at);
        self.recovery_lexer = Some(tokens.clone());
        tokens
    }

    /// jq's recovery from a syntax error in an object construction's entry (#7716), in jq mode:
    /// `error` is where this parser stopped, in a key or between an entry and the next `,`.
    ///
    /// jq 1.7.1's grammar has three rules that resume such an object, and bison takes the first
    /// token after the error that one of them accepts, dropping the ones before it whatever they
    /// are: a `:` (`MkDictPair: error ':' ExpD`), whose value is read and which then fails with
    /// `May need parentheses around object key expression`, so `{1+2:3}` and `{.a:1}` are two
    /// errors; a `,` (`MkDict: error ',' MkDict`), after which the next entry is read; and the `}`
    /// (`Term: '{' error '}'`), which closes the object. An error in the key or value of an entry
    /// after a `,` (`after_comma`) is recovered from in the state after it, where a `}` resumes
    /// nothing and is dropped too (`{a:1, 2} | {3:4}` is two errors, the hint the second); one
    /// after a whole entry is met once the entries are reduced to the object's own state. The text
    /// ending first is the error alone, as before. Bison reports no syntax error before it has
    /// shifted three tokens past the one it resumed at, so an error in that stretch is dropped,
    /// here and in [`Self::finish_all`] (`{1:}` and `{1:2 3}` are not reported again); one in the
    /// value is recovered from at this object again. Bison sees the tokens flat, an
    /// interpolation's among them ([`JqTokens`]).
    ///
    /// A destructuring pattern (`pattern`) has the `:` rule alone, `ObjPat: error ':' Pattern`,
    /// with the same hint, so `. as {1:$a} | $a` is two errors too.
    ///
    /// The hint is placed at the start of the entry, which is where jq's location for the rule
    /// starts, and recorded once the value is read, after anything inside it.
    #[cold]
    #[inline(never)]
    fn recover_object_entry(
        &mut self,
        error: ParseError,
        entry_start: usize,
        after_comma: bool,
        pattern: bool,
    ) -> Result<EntryRecovery, ParseError> {
        if self.mode != ParserMode::Jq || ends_the_parse(&error) {
            return Err(error);
        }
        let mut error = error;
        loop {
            let mut tokens = self.lexer_at(error.position);
            let (resume, resume_end) = loop {
                match tokens.next() {
                    Some((_, end, RecoveryToken::Colon)) => break (EntryRecovery::Pair, end),
                    Some((_, end, RecoveryToken::Comma)) if !pattern => {
                        break (EntryRecovery::NextEntry, end)
                    }
                    Some((_, end, RecoveryToken::CloseBrace)) if !after_comma && !pattern => {
                        break (EntryRecovery::Closed, end)
                    }
                    Some(_) => {}
                    None => return Err(error),
                }
            };
            if error.position >= self.recovery_quiet_until {
                self.deferred_key_errors
                    .entry(error.position)
                    .or_insert(error);
            }
            // The third token after the one resumed at is the first whose error is reported. The
            // end of the text is a token to bison: within the first two, an error there is not.
            let mut after = self.lexer_at(resume_end);
            self.recovery_quiet_until = match (after.next(), after.next()) {
                (Some(_), Some(_)) => after.next().map_or(self.input.len(), |(start, _, _)| start),
                _ => self.input.len() + 1,
            };
            self.pos = resume_end;
            if resume != EntryRecovery::Pair {
                return Ok(resume);
            }
            self.skip_ws();
            let value = if pattern {
                self.parse_pattern().map(drop)
            } else {
                self.parse_object_value().map(drop)
            };
            match value {
                Ok(()) => {
                    // Keyed by the value's last byte, which no other record starts at, so the
                    // hint comes after the errors inside the value and before the next.
                    let key = self.pos - 1;
                    self.deferred_key_errors.entry(key).or_insert_with(|| {
                        ParseError::new(
                            "May need parentheses around object key expression",
                            entry_start,
                        )
                    });
                    return Ok(EntryRecovery::Pair);
                }
                // An error in the value is recovered from at this object again, reported unless
                // bison is still quiet, with no hint for the pair it was in (`{1:, a:2}`). One jq
                // recovers from at a bracket inside the value is not followed.
                Err(inner)
                    if ends_the_parse(&inner)
                        || !self.recovers_at_entry(resume_end, inner.position, pattern) =>
                {
                    return Err(inner)
                }
                Err(next) => error = next,
            }
        }
    }

    /// A parenthesised run of `key: value` pairs at an entry position of a yq-mode `{...}`
    /// (#4185): `{"x": 1, ("a": 2, "b": 3)}` is `{"x":1,"a":2,"b":3}`.
    ///
    /// In yq `:` is an ordinary binary operator (`CREATE_MAP`), so a pair can sit inside
    /// parentheses and the object collects whatever the group yields. Every pair inside
    /// contributes one entry, in order, exactly as if the parentheses were not there, and
    /// groups nest (`(("a": 2))`). The attempt is all-or-nothing: a group holding anything
    /// that is not a pair (`("a")`, `(.a, .b)`, `("a": 1, 2)`), or that is followed by
    /// anything but `,` or `}` (`("a": 2) | length`), is rewound untouched and parsed as the
    /// parenthesised expression it always was, which is also where its error is reported.
    /// A pair outside an object (`("a": 2)` alone) stays a parse error: yq answers a
    /// one-element sequence nested in a sequence there, a shape with no `Expr`.
    fn try_parse_yq_pair_group(&mut self, top: bool) -> Option<Vec<(ObjectEntry, Range<usize>)>> {
        if !self.paren_group_may_hold_pair() || self.pair_group_budget == 0 {
            return None;
        }
        self.pair_group_budget -= 1;
        let saved_pos = self.pos;
        let saved_depth = self.expr_depth;
        let saved_owner = self.yq_minus_owner;
        self.expr_depth += 1;
        let group = if self.expr_depth > MAX_EXPR_DEPTH {
            None
        } else {
            self.parse_yq_pair_group_body()
        };
        // Only the outermost group must end the entry; a nested one is followed by `,` or `)`.
        let group = group.filter(|_| {
            !top || {
                self.skip_ws();
                matches!(self.peek(), Some(',' | '}'))
            }
        });
        self.expr_depth = saved_depth;
        if group.is_none() {
            self.pos = saved_pos;
            self.yq_minus_owner = saved_owner;
        }
        group
    }

    /// Whether the `(` at the cursor holds a `:` directly at its own level (or inside a nested
    /// `(...)`), outside any string, bracket, brace or comment: the necessary condition for a
    /// pair group. A parenthesised key (`(.a): 1`) and a slice or object inside parentheses fail
    /// it, so they never cost an attempt, a rewind or a share of the budget.
    ///
    /// A text scan rather than a parse, so a miss can only be a program this scan misjudges
    /// (single-quoted text, which yq's lexer rejects anyway): it then keeps its old meaning.
    fn paren_group_may_hold_pair(&self) -> bool {
        let bytes = self.input.as_bytes();
        let mut stack: Vec<u8> = Vec::new();
        let mut i = self.pos;
        while let Some(&b) = bytes.get(i) {
            if stack.last() == Some(&b'"') {
                match b {
                    b'\\' => {
                        if bytes.get(i + 1) == Some(&b'(') {
                            stack.push(b'(');
                        }
                        i += 2;
                        continue;
                    }
                    b'"' => {
                        stack.pop();
                    }
                    _ => {}
                }
                i += 1;
                continue;
            }
            match b {
                b'#' => {
                    while bytes.get(i).is_some_and(|&c| c != b'\n') {
                        i += 1;
                    }
                    continue;
                }
                b'"' | b'(' | b'[' | b'{' => stack.push(b),
                b')' | b']' | b'}' => {
                    stack.pop();
                    if stack.is_empty() {
                        return false;
                    }
                }
                b':' if stack.iter().all(|&c| c == b'(') => return true,
                _ => {}
            }
            i += 1;
        }
        false
    }

    /// The body of [`Self::try_parse_yq_pair_group`]; a `None` makes the caller rewind.
    fn parse_yq_pair_group_body(&mut self) -> Option<Vec<(ObjectEntry, Range<usize>)>> {
        self.next(); // (
        self.skip_ws();
        let mut group = Vec::new();
        loop {
            // A nested group that is not a pair group (`((.a) + 1: 2)`) is the start of an
            // ordinary key expression, which `parse_yq_object_entry` reads from the rewound
            // position.
            let nested = if self.peek() == Some('(') {
                self.try_parse_yq_pair_group(false)
            } else {
                None
            };
            if let Some(nested) = nested {
                group.extend(nested);
            } else {
                let entry = self.parse_yq_object_entry().ok()?;
                if matches!(entry.0.key, ObjectKey::Bare) {
                    return None;
                }
                group.push(entry);
            }
            self.skip_ws();
            match self.peek() {
                Some(',') => {
                    self.next();
                    self.skip_ws();
                }
                Some(')') => {
                    self.next();
                    break;
                }
                _ => return None,
            }
        }
        Some(group)
    }

    /// [`Self::parse_yq_object_entry`] for an entry of the object itself; one after a `,` is the
    /// right side of yq's `,` (#8048). Out of line so the object parser's frame, which every level
    /// of nesting pays, stays as it was.
    #[inline(never)]
    fn parse_yq_object_entry_after(
        &mut self,
        after_comma: bool,
    ) -> Result<(ObjectEntry, Range<usize>), ParseError> {
        let claimed = after_comma && self.claim_yq_minus_owner(YqMinusOwner::Named(","));
        let entry = self.parse_yq_object_entry();
        self.release_yq_minus_owner(claimed);
        entry
    }

    /// One entry of a yq-mode `{...}` (#2783): `key: value`, or a bare expression.
    ///
    /// yq parses the key as a full expression (`{.a: 5}`, `{1: 2}`,
    /// `{"a" | "b": 1}`, `"k" as $a | {$a: 3}` all parse), and `:` is just the
    /// binary operator that pairs it with the value. A string literal with no
    /// interpolation is folded back to [`ObjectKey::Literal`] so the common
    /// `{"a": 1}` keeps the shape the evaluators' fast path expects.
    ///
    /// Also answers the range of [`Self::spelled_nulls`] the key took (#8125): its `~` tokens, and
    /// its other spellings of `null` (#8182).
    fn parse_yq_object_entry(&mut self) -> Result<(ObjectEntry, Range<usize>), ParseError> {
        let tildes_before = self.spelled_nulls.len();
        let mut first = self.parse_pipe_no_comma_with_booleans()?;
        let tildes = tildes_before..self.spelled_nulls.len();
        self.skip_ws();
        if self.peek() != Some(':') {
            let entry = ObjectEntry {
                key: ObjectKey::Bare,
                value: first,
            };
            return Ok((entry, 0..0));
        }
        self.next();
        self.skip_yq_space();
        self.skip_ws();
        let claimed = self.claim_yq_minus_owner(YqMinusOwner::Named(":"));
        let value = self
            .hoist_yq_traversal_onto(&mut first, true)
            .and_then(|()| self.parse_object_value());
        self.release_yq_minus_owner(claimed);
        let value = value?;
        let key = match first {
            Expr::Literal(Literal::String(s)) => ObjectKey::Literal(s.into_string()),
            other => ObjectKey::Expr(Box::new(other)),
        };
        Ok((ObjectEntry { key, value }, tildes))
    }

    /// Spell the `~` keys of one object's `entries` (#8125), and those written `Null`, `NULL` or
    /// another case of `null` (#8182), given for each entry that took one its index and the range
    /// of `spellings` it took. All of them or none: beside a `~` whose key also holds a `null`
    /// (`(~, null)`) or is not only literals (`(.a, ~)`), and so still spells `null`, a key `~`
    /// can make two members where one was before and yq has one. A key read at run time has its
    /// document's spelling (#2802), so it takes nothing from the others.
    fn spell_tilde_entries(
        entries: &mut [ObjectEntry],
        tilde_entries: &[(usize, Range<usize>)],
        spellings: &[&str],
    ) {
        // A bare entry (#2783) merges what it holds with the pairs.
        let only_pairs = !entries.iter().any(|e| matches!(e.key, ObjectKey::Bare));
        // Whether no `null` of a key that took a `~` was written `null`.
        let all_tildes = tilde_entries
            .iter()
            .all(|(index, tildes)| match &entries[*index].key {
                ObjectKey::Expr(key) => Self::null_literal_count(key) == Some(tildes.len()),
                ObjectKey::Literal(_) | ObjectKey::Bare => false,
            });
        if !only_pairs || !all_tildes {
            return;
        }
        for (index, tildes) in tilde_entries {
            if let ObjectKey::Expr(key) = &mut entries[*index].key {
                let mut spelled = spellings[tildes.clone()].iter().copied();
                Self::spell_null_literals_as_tilde(key, &mut spelled);
            }
        }
    }

    /// How many `null` literals `key` holds, when it is nothing but literals, in parentheses and
    /// unions (#8125); `None` for any other expression.
    fn null_literal_count(key: &Expr) -> Option<usize> {
        match key {
            Expr::Literal(Literal::Null) => Some(1),
            Expr::Literal(_) => Some(0),
            Expr::Paren(inner) => Self::null_literal_count(inner),
            Expr::Comma(branches) => branches.iter().map(Self::null_literal_count).sum(),
            _ => None,
        }
    }

    /// Replace every `null` literal of a key [`Self::null_literal_count`] accepts with the string
    /// it was written as, `~` (#8125) or `Null` (#8182), taken from `spelled` in source order.
    /// Only for a key none of whose `null`s was written `null`. The key stays
    /// [`ObjectKey::Expr`], so it is not taken for a key the filter spells as a string (#8137).
    fn spell_null_literals_as_tilde<'s>(
        key: &mut Expr,
        spelled: &mut impl Iterator<Item = &'s str>,
    ) {
        match key {
            // The caller checked the key holds as many nulls as `spelled` has spellings.
            Expr::Literal(lit @ Literal::Null) => {
                *lit = Literal::String(spelled.next().unwrap_or_default().into());
            }
            Expr::Paren(inner) => {
                Self::spell_null_literals_as_tilde(inner, spelled);
                if matches!(inner.as_ref(), Expr::Literal(Literal::String(_))) {
                    *key = core::mem::replace(inner.as_mut(), Expr::Identity);
                }
            }
            Expr::Comma(branches) => {
                for branch in branches {
                    Self::spell_null_literals_as_tilde(branch, spelled);
                }
            }
            _ => {}
        }
    }

    /// Whether the string literal at the cursor holds an interpolation (`\(`), without consuming it.
    fn string_literal_has_interpolation(&self) -> bool {
        let bytes = self.input.as_bytes();
        let mut i = self.pos + 1;
        while let Some(&b) = bytes.get(i) {
            match b {
                b'\\' => {
                    if bytes.get(i + 1) == Some(&b'(') {
                        return true;
                    }
                    i += 2;
                }
                b'"' => return false,
                _ => i += 1,
            }
        }
        false
    }

    /// An object key that is a string with an interpolation, or a format applied to a string
    /// (`"a\(.k)"`, `@base64 "a\(.k)"`), as jq's `String` production allows (#5298); jq mode only.
    /// `None`, with the cursor where it was, for a key that is anything else: a plain string stays
    /// [`ObjectKey::Literal`], and a bare `@name` is no key.
    fn try_parse_interpolated_key(&mut self) -> Result<Option<Expr>, ParseError> {
        if self.mode != ParserMode::Jq {
            return Ok(None);
        }
        match self.peek() {
            Some('"') if self.string_literal_has_interpolation() => {
                let string = self.parse_string_or_interpolation()?;
                Ok(Some(self.finish_string(string, None)))
            }
            Some('@') => {
                let start = self.pos;
                let format = self.parse_format_string()?;
                self.skip_ws();
                if self.peek() != Some('"') {
                    self.pos = start;
                    return Ok(None);
                }
                let string = self.parse_string_or_interpolation()?;
                Ok(Some(self.finish_string(string, Some(&format))))
            }
            _ => Ok(None),
        }
    }

    /// The value of an object-construction entry.
    ///
    /// This position is jq's `ExpD`, not `Exp`. The `,` boundary is only one
    /// half of what that means here:
    ///
    /// - the `,` separates entries, so a value must stop at it or `{a: 1,
    ///   b: 2}` reads `1, b` as one value (#462);
    /// - the `Exp`-level constructs jq 1.7.1 rejects *at compile time* in
    ///   this position -- a bare `if`/`reduce`/`foreach`/`try`/`label`/`def`,
    ///   an `as`-binding, a binary operator (`1+2`), or a generic trailing
    ///   `?` (`error("x")?`) -- must be refused too, or `{a: if true then 1
    ///   else 2 end}` quiet-accepts what real jq errors on ("unexpected if").
    ///   Confirmed live against jq 1.7.1: bare `if` is exit 3 while
    ///   `{a: (if true then 1 else 2 end)}` is fine.
    ///
    /// The restriction is jq-mode only. Real yq parses the same position as a
    /// full expression, and its own precedence ranks `and`/`or` above `:` and
    /// `,` -- see `parse_pipe_no_comma_with_booleans` (#2506).
    fn parse_object_value(&mut self) -> Result<Expr, ParseError> {
        match self.mode {
            ParserMode::Jq => self.parse_expd_value(),
            ParserMode::Yq => self.parse_pipe_no_comma_with_booleans(),
        }
    }

    /// jq's `ExpD` production (`parser.y`: `ExpD: ExpD '|' ExpD | '-' ExpD |
    /// Term`) for an object-construction value: a `Term` (with unary negation
    /// folded in at `parse_primary`) and `|`-chains of those, stopping at the
    /// entry-separating `,`.
    fn parse_expd_value(&mut self) -> Result<Expr, ParseError> {
        let first = self.parse_expd_term()?;
        self.skip_ws();

        if self.peek() != Some('|') {
            return Ok(first);
        }

        let mut exprs = vec![first];

        while self.peek() == Some('|') {
            self.next();
            self.skip_ws();
            exprs.push(self.parse_expd_term()?);
            self.skip_ws();
        }

        Ok(Expr::pipe(exprs))
    }

    /// One `ExpD` operand (`'-' ExpD | Term`).
    ///
    /// Unary minus needs no special handling of its own here: the `-` arm of
    /// `parse_primary` already folds `-1` into the negative-literal token
    /// (#1035/#3044) when a digit follows and otherwise builds
    /// [`Expr::Negate`], propagating its operand's term-status either way
    /// (#3038) -- so `-.foo` parses, `-if true then 1 else 2 end` leaves the
    /// flag `false` and is rejected below, and negative-literal fidelity is
    /// the same as for the identical text spelled outside an object.
    /// `expd_operand` is what keeps that arm to jq's `'-' ExpD` here: outside
    /// an object it takes the multiplicative chain after its operand (`'-'
    /// Exp`, #3397), and `{a: -1 * 2}` must stay the syntax error it is in jq.
    ///
    /// What this function adds on top of `parse_primary` is the jq `Term`
    /// *test*, since `parse_primary` is deliberately shared with the full
    /// `Exp` grammar and accepts more than a `Term`:
    ///
    /// - a bare `if`/`reduce`/`foreach`, and any generic trailing `EXPR?`
    ///   demotion, are recorded as non-Terms by `last_primary_is_term`
    ///   (#3038), rejected here on that flag;
    /// - `try`/`label`/`def` are also `Exp`-level in jq's grammar even
    ///   though they can leave the flag `true` (their operands/bodies are
    ///   Terms), so they are rejected by the keyword the operand is written
    ///   with ([`Parser::at_exp_level_keyword`]). That test must survive
    ///   unary `-`: `ExpD`'s own `'-' ExpD` recursion keeps `-try .`, `-label
    ///   $x | 1`, `-def f: 1; f` inside the value grammar, where real jq 1.7.1
    ///   rejects each at compile time, while `{a: -(try .)}` is a legal
    ///   `Term`. Every other real `Term` shape -- `break $x`, `..`, `.foo?`,
    ///   `1[0]`, `(if ... end)`, `@fmt`, negative literals -- is unaffected.
    fn parse_expd_term(&mut self) -> Result<Expr, ParseError> {
        let exp_level_keyword = self.at_exp_level_keyword();
        let outer = core::mem::replace(&mut self.expd_operand, true);
        let term = self.parse_primary();
        self.expd_operand = outer;
        let term = term?;
        self.skip_ws();

        if !self.last_primary_is_term || exp_level_keyword {
            return Err(ParseError::new(
                "object value after ':' must be a term (parenthesize a full expression)",
                self.pos,
            ));
        }
        Ok(term)
    }

    /// Whether the text at the cursor -- past whitespace and any unary `-` -- begins with the
    /// keyword `try`, `label` or `def`: an `Exp`-level construct that only a full expression may
    /// use ([`Parser::parse_expd_term`]). The cursor is left where it was.
    ///
    /// The test reads the source, not the parsed [`Expr`]: a call jq defines in its builtins is a
    /// `Term` however the parser spells it, and #7602 spells `map(f)`, `with_entries(f)` and
    /// `walk(f)` with a `?//` in `f` as an [`Expr::FuncDef`], which a variant test refused as if a
    /// `def` had been written there (#7720).
    fn at_exp_level_keyword(&mut self) -> bool {
        let start = self.pos;
        loop {
            self.skip_ws();
            if self.peek() != Some('-') {
                break;
            }
            self.next();
        }
        let found = ["try", "label", "def"]
            .iter()
            .any(|keyword| self.matches_keyword(keyword));
        self.pos = start;
        found
    }

    /// Parse a primary expression (atoms and parenthesized expressions), then
    /// check for trailing `?` (jq's postfix `try` shorthand), which applies
    /// to any Term - not just path expressions. Field/bracket access already
    /// consume their own narrower `?` inline (see
    /// `parse_index_bracket_with_optional` and the dot-field branch below),
    /// so by the time control reaches here any such `?` is already gone;
    /// this wraps each `?` still left over the whole term. jq permits repeated
    /// generic `?`; default yq's field and bracket optionals are handled by
    /// their own productions. `--jq-extensions` enables the generic form.
    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        self.expr_depth += 1;
        let result = if self.nesting_exceeded() {
            Err(self.nesting_error())
        } else {
            self.parse_primary_optional()
        };
        // Decremented on the error path too, so a caller that recovers from a
        // `ParseError` higher up does not see a permanently inflated depth.
        self.expr_depth -= 1;
        result
    }

    /// Account for left-nesting built by a binary-operator loop.
    ///
    /// `parse_additive`, `parse_and` and their siblings iterate rather than
    /// recurse, so [`Parser::parse_primary`]'s guard never sees them -- but
    /// each iteration still wraps the accumulated `left` in another node, so
    /// `1 + 1 + ... + 1` builds a chain-length-deep tree the evaluator and
    /// `Drop` have to walk later. Measured on `main`, that aborted with
    /// SIGABRT at 6206 terms in a release build and 596 in a debug one --
    /// the same hazard class as the prefix constructs, just reached by
    /// iteration, and trivially constructible either way.
    ///
    /// `parse_comparison` is charged in yq mode only: jq's comparison
    /// operators are non-associative, so in jq mode it parses at most one of
    /// them and cannot build a chain, while yq's fold from the right and a
    /// chain's links are nested nodes just like a run of `+` (#5629).
    ///
    /// `extra` is added to the current nesting depth rather than replacing
    /// it, so a chain written inside parentheses is charged for both.
    fn check_expr_nesting(&self, extra: usize) -> Result<(), ParseError> {
        if self.expr_depth + extra > MAX_EXPR_DEPTH {
            return Err(ParseError::new(
                format!("expression nesting exceeds depth limit of {MAX_EXPR_DEPTH}"),
                self.pos,
            ));
        }
        Ok(())
    }

    /// Whether the nesting at the cursor is past the limit: [`MAX_EXPR_DEPTH`] levels, or, under
    /// [`Self::stack_room`], that room, at [`EXPR_LEVEL_STACK`] a level and [`CHAIN_LINK_STACK`] for
    /// every chain link of the program read so far (#7435).
    fn nesting_exceeded(&self) -> bool {
        match self.stack_room {
            Some(room) => {
                self.expr_depth * EXPR_LEVEL_STACK + self.chain_links * CHAIN_LINK_STACK > room
            }
            None => self.expr_depth > MAX_EXPR_DEPTH,
        }
    }

    /// The refusal of a program nested past [`Self::nesting_exceeded`]'s limit: jq's own words for a
    /// program too deep for its parser's stack, `memory exhausted`, under the native stack's limit
    /// (#7435), and the fixed limit's own words under that. Out of line, as a recursive parse
    /// function raises it.
    #[cold]
    #[inline(never)]
    fn nesting_error(&self) -> ParseError {
        match self.stack_room {
            Some(_) => stack_exhausted_error(self.pos),
            None => ParseError::new(
                format!("expression nesting exceeds depth limit of {MAX_EXPR_DEPTH}"),
                self.pos,
            ),
        }
    }

    /// Accounts for the `chain_depth`th link of a binary-operator chain read in a loop (or the
    /// `chain_depth`th postfix `?` of a term), which wraps the chain so far in another node: against
    /// [`MAX_EXPR_DEPTH`] on its own ([`Self::check_expr_nesting`]), or under
    /// [`Self::stack_room`] as one more level of the program's (#7435), so that a jq program's
    /// `or` chain of a few hundred allow-list terms is read where jq reads it.
    fn check_chain_link(&mut self, chain_depth: usize) -> Result<(), ParseError> {
        if self.stack_room.is_none() {
            return self.check_expr_nesting(chain_depth);
        }
        self.chain_links += 1;
        if self.nesting_exceeded() {
            return Err(self.nesting_error());
        }
        Ok(())
    }

    /// The real `parse_primary` body, entered only through the depth-checked
    /// wrapper above -- every recursive descent goes back through
    /// `self.parse_primary()`, not this function, so the counter sees every
    /// nesting level.
    fn parse_primary_optional(&mut self) -> Result<Expr, ParseError> {
        let mut expr = self.parse_primary_inner()?;
        let mut wraps = 0;
        loop {
            self.skip_ws();
            if (self.mode == ParserMode::Yq && !self.jq_extensions) || !self.at_postfix_question() {
                break;
            }
            self.next();
            wraps += 1;
            self.check_chain_link(wraps)?;
            // #3038: this generic `EXPR?` suppression is jq's `Exp: Exp
            // '?'` production, never `Term` -- unlike `.foo?`/`.[0]?`
            // (handled entirely inside `parse_postfix`'s own loop, which
            // this function never reaches for those), which stays a `Term`.
            // Confirmed live against jq 1.7.1: `error("x")? as $z` is
            // rejected even though `error("x")` alone is an ordinary
            // (Term-shaped) function call -- the `?` alone demotes it,
            // regardless of what it wraps.
            self.last_primary_is_term = false;
            expr = Expr::Optional(Box::new(expr));
        }
        if self.mode == ParserMode::Jq && self.peek_str(3) == "?//" {
            return Err(ParseError::new(
                "syntax error, unexpected '?//' (only valid between destructuring alternatives)",
                self.pos,
            ));
        }
        self.last_primary_ended_generic_optional = wraps > 0;
        Ok(expr)
    }

    fn parse_primary_inner(&mut self) -> Result<Expr, ParseError> {
        self.skip_ws();

        // #3038: every arm below is a `Term` in jq's grammar and falls
        // through to the tail past the match, which records that -- except
        // the three `Exp`-only alternatives (`if`/`reduce`/`foreach`),
        // which `return` early having already recorded the opposite. See
        // `last_primary_is_term`'s own doc comment for why this single
        // flag is enough without threading a value through every caller.
        let result = match self.peek() {
            // Parenthesized expression
            Some('(') => {
                self.next();
                let expr = self.parse_expr()?;
                self.expect(')')?;
                let paren = Expr::Paren(Box::new(expr));
                // Check for postfix operations after parentheses
                self.parse_postfix(paren)
            }

            // Array construction. #2667: a collection literal is a primary
            // term in jq's own grammar, exactly like the parenthesized form
            // just above, so the postfix chain applies to it directly --
            // `[1,2][]`, `[1,2][0]` and `[1,2][0:1]` are all valid jq 1.7.1
            // and were parse errors here. Only `(...)` routed through
            // `parse_postfix`, which is why `([1,2])[]` always worked.
            Some('[') => {
                let array = self.parse_array_construction()?;
                self.parse_postfix(array)
            }

            // Object construction -- same #2667 fix, for `{a:1}.a` and
            // `{a:1}["a"]`.
            Some('{') => {
                let object = self.parse_object_construction()?;
                self.parse_postfix(object)
            }

            // String literal or interpolation. #2741: same `Term` rule
            // #2667 fixed for collection literals -- `"abc"[0:1]`/
            // `"abc"[0]`/`"abc"[]` are all valid jq 1.7.1 and were parse
            // errors here, since only `(...)`/`[...]`/`{...}` routed
            // through `parse_postfix`. This covers plain and interpolated
            // strings alike (`parse_string_or_interpolation` returns one
            // `Expr` either way); confirmed live that jq applies the same
            // postfix chain to an interpolated string (`"\(1)"[0:1]` is
            // `"1"`). See `postfix_if_jq`'s own doc comment for the
            // jq-mode gate.
            Some('"') => {
                let string = self.parse_string_or_interpolation()?;
                self.postfix_if_jq(self.finish_string(string, None))
            }

            // Format strings: @text, @json, @uri, etc. #2741 review: the
            // same `Term` rule applies here too -- `@base64[0]` is a valid
            // (if always-erroring at runtime, "Cannot index string with
            // number") jq 1.7.1 program, confirmed live, and real yq
            // rejects it at parse time the same way it rejects the string/
            // number cases (confirmed live against v4.53.3).
            //
            // #3316: a format directly followed by a string literal/
            // interpolation (`@base64 "v=\(1)"`) desugars to the plain
            // interpolation with each `\(E)` replaced by `E | @fmt`, jq's
            // own `gen_format(E, fmt)` rule -- confirmed live that a
            // literal with no interpolation returns unchanged (`@base64
            // "abc"` -> `"abc"`, the format never runs) and that the
            // result is a Term (`@base64 "v" [0:1]` valid, `@base64 "v=\
            // (1)" as $v | $v` valid). jq mode only: yq's lexer rejects a
            // format followed by a string outright (`bad expression`),
            // and `succinctly yq` already matches that by leaving this
            // arm's original `postfix_if_jq` path untouched below.
            Some('@') => {
                let format = self.parse_format_string()?;
                // Unconditional, not jq-mode-gated: harmless in yq mode too --
                // `parse_with_mode_and_extensions`'s own top-level `skip_ws`
                // (run before its final `is_eof` check) already lands on the
                // same position by the time any error is reported, since
                // `skip_ws` is idempotent. Gating this call added no observable
                // difference and only invited a second, driftable copy of the
                // `self.mode == ParserMode::Jq` test just below.
                self.skip_ws();
                if self.mode == ParserMode::Jq && self.peek() == Some('"') {
                    let s = self.parse_string_or_interpolation()?;
                    let formatted = self.finish_string(s, Some(&format));
                    self.parse_postfix(formatted)
                } else {
                    self.postfix_if_jq(self.shadowed(format))
                }
            }

            // Number literal (starts with digit). #2741, same reasoning as
            // the string arm above -- `1[0]` is a valid (if
            // always-erroring at runtime, "Cannot index number with
            // number") jq 1.7.1 program and was a parse error here. Also
            // deliberately not extended to the unary-minus arm below: real
            // jq's `-1[0]` parses as `-(1[0])` (confirmed live: errors
            // "Cannot index number with number", naming the *positive*
            // operand), which would need that arm to stop eagerly folding
            // `-`+digits into one negative-literal token whenever a
            // postfix could follow -- a materially larger restructure of
            // the #1035 negative-literal-preservation logic there, out of
            // this issue's scope.
            Some(c) if c.is_ascii_digit() => {
                let lit = self.parse_number_literal()?;
                self.postfix_if_jq(Expr::Literal(lit))
            }

            // Unary minus: either a negative number literal or negation of an expression
            Some('-') => {
                // Check if this is a negative number literal (- followed by digit)
                let mut folded = None;
                if self
                    .peek_str(2)
                    .chars()
                    .nth(1)
                    .is_some_and(|c| c.is_ascii_digit())
                {
                    let start = self.pos;
                    let lit = self.parse_number_literal()?;
                    // #3397: an `as` or a multiplicative operator after the
                    // literal means the negation covers it (jq's `'-' Exp`).
                    // #7739: jq negates a literal through `_negate` too, and a
                    // negative number is no constant to `constant_fold`.
                    if self.mode == ParserMode::Jq
                        && (self.shadows_operators || self.negation_scopes_over_what_follows())
                    {
                        self.pos = start;
                    } else {
                        folded = Some(lit);
                    }
                }
                if let Some(lit) = folded {
                    match lit {
                        // #7453: jq's grammar reads a leading `-` as unary
                        // negation of the number token, and jq 1.8's
                        // `_negate` keeps a literal operand a literal
                        // (jqlang/jq#3242, fixing jq 1.7.1's conversion to a
                        // double, jqlang/jq#2704): `-1.500` prints `-1.500`,
                        // `-1e1000` `-1E+1000`, and `-1` compares with an
                        // input `-1.00000000000000000001` exactly. So the
                        // folded token is the literal as written, except a
                        // zero, which decNumber negates to positive zero
                        // (`-0` is `0`, `-0.0` is `0.0`; see
                        // `jq_negated_literal`). yq keeps the literal as
                        // written at every magnitude, `-0` included.
                        //
                        // Until #7453 this followed jq 1.7.1 instead: a float
                        // split into `-1 * <literal>` (#1035), an integer past
                        // `2^53` folded to the rounded `Literal::Float`
                        // (#3044/#3075) and `-0` kept its sign.
                        Literal::NumberLiteral(repr, text)
                            if self.mode == ParserMode::Jq
                                && crate::jq::value::literal_rounds_to_zero(&text[1..]) =>
                        {
                            let repr = match repr {
                                NumberRepr::Int(_) => NumberRepr::Int(0),
                                NumberRepr::Float(_) => NumberRepr::Float(0.0),
                            };
                            Ok(Expr::Literal(Literal::NumberLiteral(
                                repr,
                                text[1..].to_string(),
                            )))
                        }
                        lit => Ok(Expr::Literal(lit)),
                    }
                } else {
                    // Unary minus: negate the following expression.
                    //
                    // `Expr::Negate`, not `(0 - expr)` (#1056): IEEE-754
                    // `0.0 - 0.0` is positive zero, silently losing the sign
                    // of a zero-valued operand (`-.a` on `0.0` dropped jq's
                    // `-0` to plain `0`). Also not `(-1 * expr)` (an earlier
                    // draft of this fix, reverted after code review): `*`
                    // has its own string-repetition and null-passthrough
                    // semantics that have nothing to do with negation, so
                    // `-"abc"`/`-null` silently returned `null` instead of
                    // erroring.
                    //
                    // #8048: yq has no unary minus. Its `-` is `Subtract` alone, so
                    // a `-` that is no number's sign leaves its tree builder one
                    // argument short, `--jq-extensions` or not (it is the builder
                    // that refuses, not the lexer #1512's gate stands in for).
                    if self.mode == ParserMode::Yq {
                        return Err(yq_unary_minus(self.input, self.yq_minus_owner, self.pos));
                    }
                    self.next(); // consume '-'
                                 // #3038: jq's grammar has `Term: '-' Term` but negating
                                 // a non-Term needs the separate, non-Term `Exp: '-'
                                 // Exp` production instead -- so unary minus propagates
                                 // its operand's own term-status rather than fixing one.
                                 // Confirmed live: `-reduce (1,2,3) as $i (0;.+$i) as $z`
                                 // is rejected in jq 1.7.1 even though `-5 as $z` (a
                                 // negative literal, which the literal branch above
                                 // hands to this arm, #3397) and `-. as $z` are
                                 // accepted. `return` here (skipping
                                 // this function's shared "it's a Term" tail below) is
                                 // what makes the propagation stick -- the tail would
                                 // otherwise blindly overwrite whatever `self.parse_
                                 // primary()` just recorded for `operand`.
                                 // #3397: in jq mode a Term followed by `as` binds right
                                 // here, so `-T as $x | B` negates the whole binding, as
                                 // jq's `'-' Exp` does (see `parse_operand`).
                                 //
                                 // An object value (`ExpD`) takes no binding -- `{a: -.b as $x |
                                 // $x}` is a syntax error in jq -- so its operand stays a plain
                                 // primary and the `as` is left for the object parser to refuse.
                    let first = if self.expd_operand {
                        self.parse_primary()?
                    } else {
                        let term = self.parse_primary()?;
                        self.bind_as_if_present(term, 1)?
                    };
                    // jq's `'-' Exp` makes the negation cover the
                    // multiplicative chain after its operand: `-.a * 2` is
                    // `-(.a * 2)`. (yq mode refused the `-` above.)
                    let operand = if !self.expd_operand {
                        self.parse_multiplicative_from(first)?
                    } else {
                        first
                    };
                    return Ok(self.shadowed(Expr::Negate(Box::new(operand))));
                }
            }

            // #5299: in jq a `.` followed by a digit is a number (`.5`, `.00005`), as its lexer
            // takes the longest token. yq keeps a field name there (`.1` is the key `1`).
            Some('.')
                if self.mode == ParserMode::Jq
                    && self
                        .peek_str(2)
                        .chars()
                        .nth(1)
                        .is_some_and(|c| c.is_ascii_digit()) =>
            {
                let lit = self.parse_number_literal()?;
                self.postfix_if_jq(Expr::Literal(lit))
            }

            // Dot-based expressions
            Some('.') => {
                self.next();
                // Where the `.` itself ended -- `skip_ws` moving past here
                // is what makes `. style = ...` a root metadata write (#798)
                // rather than a field access, see below.
                let dot_end = self.pos;
                self.skip_ws_after_dot();
                // #5447: in jq a `.` is a token of its own and `.name` is another, so whitespace
                // after the dot ends the identity: `. .a` is the identity with a `.a` suffix and
                // `. a` is a syntax error. yq's whitespace after a dot carries meaning of its
                // own (#798, #4237), so only jq mode reads it this way.
                let jq_gap = self.mode == ParserMode::Jq && self.pos > dot_end;
                // #5452: yq's lexer ends the identity at the gap too: `. a`, `. "a"` and
                // `. ["a"]` are errors there. Only the root metadata write (#798) and the
                // terminators read past it.
                let yq_gap = self.mode == ParserMode::Yq && self.pos > dot_end;

                // `. .a`, `. ."a"`, `. .["a"]`: the second dot is a suffix, not half of `..`.
                if jq_gap && self.peek() == Some('.') {
                    let term = self.parse_postfix(Expr::Identity)?;
                    self.last_primary_is_term = true;
                    return Ok(term);
                }

                // Check for `..` (recursive descent)
                if self.peek() == Some('.') {
                    self.next();
                    // yq's `...` (#2796, #7069, #8718) is `..` that also visits mapping keys.
                    // Parsed natively as `Expr::RecursiveDescentWithKeys` everywhere so value
                    // reads, cursor walks, metadata assignments, and write/`del` targets all stop
                    // at alias nodes and track paths uniformly.
                    if self.mode == ParserMode::Yq && self.peek() == Some('.') {
                        self.next();
                        self.skip_ws();
                        self.last_primary_is_term = true;
                        return Ok(Expr::RecursiveDescentWithKeys);
                    }
                    // jq reads a suffix after `..` as a postfix on the term (`..[0]?`, `..[]?`,
                    // `.. .a`), which yq's lexer rejects (#5248), so only jq mode takes it.
                    let term = self.postfix_if_jq(self.shadowed(Expr::RecursiveDescent))?;
                    self.last_primary_is_term = true; // #3038: leaf Term, no recursion below to reset a stale flag
                    return Ok(term);
                }

                // Check for `.[...]` (index/iterate). A leading bracket indexes
                // the identity, so a dynamic key gets `.` as its target.
                if self.peek() == Some('[') && !yq_gap {
                    let bracket = self.parse_index_bracket_with_optional("TRAVERSE_ARRAY")?;
                    let mut chain = vec![Expr::Identity];
                    push_bracket(&mut chain, bracket, self.mode == ParserMode::Yq);
                    let first = match chain.len() {
                        // A static bracket leaves `[Identity, elem]`; the
                        // Identity is redundant as a chain head.
                        2 => chain.pop().unwrap(),
                        _ => Expr::pipe(chain),
                    };
                    let result = self.parse_postfix(first)?;
                    // #3038: `.[EXPR]` is a Term regardless of what EXPR
                    // is -- parsing it above may have left the flag
                    // reflecting EXPR's own (irrelevant) shape.
                    self.last_primary_is_term = true;
                    return Ok(result);
                }

                // Check for identity (just `.`)
                //
                // #2800: `.*` and `.*c` are a wildcard key in yq (no space after the dot, which is
                // what tells them from `. * 2`), so the `*` is not a multiplication here.
                //
                // #4237: more generally, yq's `.` followed at once by any character that is
                // not in `is_yq_path_element_char`'s exclusions starts a name, operator
                // characters included (`.>1` is the key `>1`, not a comparison).
                //
                // #5590: in jq a word at once after the dot is a field name even when it spells a
                // keyword that ends an expression (`.then`, `.and`, `.end`); only a gap before
                // it (`. and true`, `if . then 1 end`) leaves the dot as the identity.
                if (self.is_eof() || self.is_expr_terminator())
                    && !(self.mode == ParserMode::Yq
                        && self.pos == dot_end
                        && self.peek().is_some_and(is_yq_path_element_char))
                    && !(self.mode == ParserMode::Jq
                        && self.pos == dot_end
                        && self.peek().is_some_and(is_ident_start_char))
                {
                    self.last_primary_is_term = true; // #3038: leaf Term
                    return Ok(Expr::Identity);
                }

                // #5447: a name after a gap is not this `.`'s field; leave it, so the caller
                // meets it as the stray token jq's grammar does.
                if jq_gap && self.peek().is_some_and(is_ident_start_char) {
                    self.last_primary_is_term = true; // #3038: leaf Term
                    return Ok(Expr::Identity);
                }

                // yq metadata-assignment grammar (#798): `. <slot> = value` /
                // `. <slot> |= filter` addresses the *root* node's metadata
                // (`. style = "flow"` live-verified against pinned yq to mean
                // exactly that, not "assign to a field named `style`"). This
                // parser otherwise treats `.` followed by whitespace then an
                // identifier identically to `.identifier` (the `skip_ws()`
                // above), so without this check the keyword would be
                // swallowed here as an ordinary field name before
                // `parse_assignment`'s own metadata-op lookahead ever gets a
                // chance to see it.
                //
                // The whitespace is the discriminator, exactly as in real
                // yq's lexer: `.style = 2` (no gap) is an ordinary write to
                // a field named `style`, `. style = "flow"` (gap) is the
                // root's own style. Without the `pos > dot_end` guard every
                // top-level key named after one of the seven keywords broke
                // (`.style = 2` raised `unknown style 2`, `.comments = []`
                // raised "not yet supported", and `.anchor = "x"` /
                // `.line_comment = "x"` silently discarded the write --
                // caught in review). Only fires when the keyword really is
                // followed by `=`/`|=` -- `. style` alone (no operator that
                // follows) is not a field access: yq answers `bad expression`, and the gap
                // gate below (#5452) refuses it.
                if self.mode == ParserMode::Yq
                    && self.pos > dot_end
                    && self.peeks_meta_op_keyword_then_assign()
                {
                    self.last_primary_is_term = true; // #3038: leaf Term
                    return Ok(Expr::Identity);
                }

                if yq_gap
                    && (self.peek().is_some_and(is_ident_start_char)
                        || matches!(self.peek(), Some('"' | '[')))
                {
                    self.last_primary_is_term = true; // #3038: leaf Term
                    return Ok(Expr::Identity);
                }

                // Check for quoted field access `."key"` (or `.@fmt "key"`, #7456)
                let mut expr = match self.parse_quoted_path_step()? {
                    Some(PathStep::Field(name)) => self.field_or_wildcard(name),
                    Some(PathStep::Computed(key)) => Expr::index_by(Expr::Identity, key),
                    None => {
                        // Field access `.foo`
                        let name = self.parse_field_ident()?;
                        self.field_or_wildcard(name)
                    }
                };

                // yq lexes a `?` after a space or newline as an error, not a
                // field suffix. Other whitespace has separate lexer behavior.
                let field_end = self.pos;
                self.skip_ws();
                if self.mode == ParserMode::Yq
                    && !self.jq_extensions
                    && self.peek() == Some('?')
                    && self.input[field_end..self.pos]
                        .bytes()
                        .any(|b| matches!(b, b' ' | b'\n'))
                {
                    return Err(ParseError::new("unexpected '?' after whitespace", self.pos));
                }
                if self.at_postfix_question() {
                    self.next();
                    expr = Expr::Optional(Box::new(expr));
                }

                self.parse_postfix(expr)
            }

            // #5456: yq's `~` is the null literal, and so is `null` in another case, such as `Null`
            // or `NULL` (#8182). It takes no postfix: yq answers `bad expression` for `~[0]`,
            // `~.a` and `Null.a`. One arm for both, so the recursive frame holds no second
            // literal (#2091's def-nesting canary).
            Some(c) if self.mode == ParserMode::Yq && self.take_yq_spelled_null(c) => {
                self.last_primary_is_term = true; // #3038: leaf Term
                Ok(Expr::Literal(Literal::Null))
            }

            // Variable reference: $varname, $__loc__, or $ENV
            Some('$') => {
                let sigil_offset = self.pos;
                let line = self.current_line();
                self.next();
                let name = self.parse_variable_name()?;
                let expr = dollar_var_expr(name, line, self.jq_pseudo_vars());
                if let Expr::Var(name) = &expr {
                    self.var_sites.push(VarSite {
                        name: name.clone(),
                        offset: sigil_offset,
                    });
                }
                self.parse_postfix(expr)
            }

            // Keywords: null, true, false, not, if, try, error, reduce, foreach, etc.
            //
            // #2728: `is_ident_start_char`, not a bare `c.is_alphabetic()`
            // -- this gate decides whether a bare name/call/keyword
            // position is even attempted at all, so it has to agree with
            // `parse_ident`'s own start-check (used by both the `$var` and
            // `.field` dispatch paths just above this arm) or a leading `_`
            // never reaches `parse_ident` in the first place, no matter how
            // permissive that function itself is. Confirmed live against jq
            // 1.7.1: `def _g: 42; _g` is `42` there and was a parse error
            // here before this fix (`is_ident_start_char`'s own doc comment
            // has the full history).
            Some(c) if is_ident_start_char(c) => {
                let keyword_start = self.pos;
                if self.matches_keyword("null") {
                    self.consume_keyword("null");
                    // #2036: `null`/`true`/`false` are literal tokens in
                    // jq's own grammar, not shadowable identifier calls --
                    // `None` here, unlike `not` and every builtin below.
                    self.zero_arity_or_wrong_arity_call(
                        keyword_start,
                        None,
                        Expr::Literal(Literal::Null),
                    )
                } else if self.matches_keyword("true") {
                    self.consume_keyword("true");
                    self.zero_arity_or_wrong_arity_call(
                        keyword_start,
                        None,
                        Expr::Literal(Literal::Bool(true)),
                    )
                } else if self.matches_keyword("false") {
                    self.consume_keyword("false");
                    self.zero_arity_or_wrong_arity_call(
                        keyword_start,
                        None,
                        Expr::Literal(Literal::Bool(false)),
                    )
                } else if self.matches_keyword("not") {
                    self.consume_keyword("not");
                    self.zero_arity_or_wrong_arity_call(keyword_start, Some("not"), Expr::Not)
                } else if self.matches_keyword("if") {
                    self.reject_unless_jq_extensions("if")?;
                    // #3038: bare `if`/`reduce`/`foreach` are `Exp`-level
                    // alternatives in jq's real grammar, not `Term`s -- only
                    // `(if ... end)` is one. Early `return` here (and in the
                    // two arms below) bypasses `parse_primary_inner`'s
                    // shared "it's a Term" tail down at the function's end,
                    // which every other arm (including the `(...)` one)
                    // falls through to. The flag is set *after* parsing,
                    // not before: `parse_if_expr` recursively parses its own
                    // branch bodies through this same function, and each of
                    // those would otherwise overwrite it back to `true` by
                    // the time this arm's own call returns.
                    let e = self.parse_without_yq_owner(Self::parse_if_expr)?;
                    self.last_primary_is_term = false;
                    return Ok(e);
                } else if self.matches_keyword("try") {
                    self.reject_unless_jq_extensions("try")?;
                    // #3038: `try`'s own grammar production is unconditionally
                    // a Term in jq (`try . as $z | $z` is accepted), but its
                    // operand/catch-handler are each parsed via a nested
                    // `parse_primary()` call, not through `parse_binding` --
                    // so a bare if/reduce/foreach *there* still needs to
                    // reject a further `as` immediately following the whole
                    // `try` (confirmed live: `try if true then 1 end as $z`
                    // is rejected, `try . as $z` is accepted). `return` here
                    // propagates whichever of those two calls ran last
                    // (`self.last_primary_is_term`, already correctly set by
                    // it) instead of letting the shared tail below blindly
                    // overwrite it with `true`.
                    return self.parse_without_yq_owner(Self::parse_try_expr);
                } else if self.matches_keyword("error") {
                    self.parse_shadowable_special_form(
                        keyword_start,
                        "error",
                        Self::parse_error_expr,
                    )
                } else if self.matches_keyword("reduce") {
                    self.reject_unless_jq_extensions("reduce")?;
                    let e = self.parse_without_yq_owner(Self::parse_reduce_expr)?;
                    self.last_primary_is_term = false;
                    return Ok(e);
                } else if self.matches_keyword("foreach") {
                    self.reject_unless_jq_extensions("foreach")?;
                    let e = self.parse_without_yq_owner(Self::parse_foreach_expr)?;
                    self.last_primary_is_term = false;
                    return Ok(e);
                } else if self.matches_keyword("JOIN") {
                    self.reject_unless_jq_extensions("JOIN")?;
                    self.parse_shadowable_special_form(keyword_start, "JOIN", Self::parse_join_expr)
                } else if self.matches_keyword("limit") {
                    self.reject_unless_jq_extensions("limit")?;
                    self.parse_shadowable_special_form(keyword_start, "limit", |p: &mut Self| {
                        p.parse_without_yq_owner(Self::parse_limit_expr)
                    })
                } else if self.matches_keyword("until") {
                    self.reject_unless_jq_extensions("until")?;
                    self.parse_shadowable_special_form(keyword_start, "until", |p: &mut Self| {
                        p.parse_without_yq_owner(Self::parse_until_expr)
                    })
                } else if self.matches_keyword("while") {
                    self.reject_unless_jq_extensions("while")?;
                    self.parse_shadowable_special_form(keyword_start, "while", |p: &mut Self| {
                        p.parse_without_yq_owner(Self::parse_while_expr)
                    })
                } else if self.matches_keyword("repeat") {
                    self.reject_unless_jq_extensions("repeat")?;
                    self.parse_shadowable_special_form(keyword_start, "repeat", |p: &mut Self| {
                        p.parse_without_yq_owner(Self::parse_repeat_expr)
                    })
                } else if self.mode == ParserMode::Yq && self.matches_keyword("filter") {
                    // #4213: yq's `filter(f)`, i.e. `[.[] | select(f)]`.
                    self.parse_shadowable_special_form(
                        keyword_start,
                        "filter",
                        Self::parse_filter_expr,
                    )
                } else if self.mode == ParserMode::Yq && self.matches_keyword("collect") {
                    // #4213: yq's `collect(f)`, i.e. `[f]`.
                    self.parse_shadowable_special_form(
                        keyword_start,
                        "collect",
                        Self::parse_collect_expr,
                    )
                } else if self.mode == ParserMode::Yq
                    && ((self.matches_keyword("to_json")
                        && !self.shadowable_defs.contains("to_json"))
                        || (self.matches_keyword("to_yaml")
                            && !self.shadowable_defs.contains("to_yaml"))
                        // #5456: yq also spells it `toyaml`.
                        || (self.matches_keyword("toyaml")
                            && !self.shadowable_defs.contains("toyaml"))
                        // #6158: and `to_json(N)` as `tojson(N)`; a bare `tojson` stays the builtin,
                        // which renders as `to_json` does in yq mode.
                        || (self.matches_keyword("tojson")
                            && self.input[self.pos + "tojson".len()..].starts_with('(')
                            && !self.shadowable_defs.contains("tojson")))
                {
                    // #4206: yq's `to_json` / `to_yaml`, each with an optional literal indent.
                    self.parse_yq_to_text_operator()
                } else if let Some((name, format)) = self.yq_encoder_operator() {
                    // #6985: yq's operator spellings of the `@csv`, `@tsv` and `@props` encoders.
                    self.consume_keyword(name);
                    self.zero_arity_or_wrong_arity_call(
                        keyword_start,
                        Some(name),
                        Expr::Format(format),
                    )
                } else if let Some((name, codec)) = self.yq_codec_operator() {
                    // #6998: yq's `from_props|csv|tsv|xml` and `to_xml`.
                    self.consume_keyword(name);
                    // `to_xml(N)` takes an indent, as `to_json(N)` does (#9063); yq refuses any
                    // traversal directly after an indented call (`to_xml(2).b`, `to_xml(2)[0]`).
                    let indent = match codec {
                        TextCodec::ToXml(_) => self.parse_yq_indent_argument()?,
                        _ => None,
                    };
                    if let Some(n) = indent {
                        Ok(Expr::Builtin(Builtin::TextCodec(TextCodec::ToXml(n))))
                    } else {
                        self.zero_arity_or_wrong_arity_call(
                            keyword_start,
                            Some(name),
                            Expr::Builtin(Builtin::TextCodec(codec)),
                        )
                    }
                } else if self.mode == ParserMode::Yq
                    && self.matches_keyword("root")
                    && !self.shadowable_defs.contains("root")
                {
                    // #6078: yq's `root`, the document's root node: `parent(-1)`.
                    self.consume_keyword("root");
                    let desugared =
                        parse_with_mode_and_extensions("parent(-1)", ParserMode::Yq, true)?;
                    self.zero_arity_or_wrong_arity_call(keyword_start, Some("root"), desugared)
                } else if self.mode == ParserMode::Yq
                    && self.matches_keyword("is_key")
                    && !self.shadowable_defs.contains("is_key")
                {
                    self.parse_yq_is_key(keyword_start)
                } else if self.mode == ParserMode::Yq
                    && self.matches_keyword("parents")
                    && !self.shadowable_defs.contains("parents")
                {
                    // #6078: yq's `parents`, the node's ancestors as a sequence, the nearest first
                    // and the document root last (`[]` at the root). `parent(n)` is empty past the
                    // root, which is where the walk stops; a document nests far less than 1000
                    // deep (`MAX_VALUE_TREE_DEPTH`), and an ancestor is a collection, never `null`
                    // or `false`, which `//` would also take for empty.
                    self.consume_keyword("parents");
                    let desugared = parse_with_mode_and_extensions(
                        "[label $out | range(1; 1000) as $n | (parent($n) // break $out)]",
                        ParserMode::Yq,
                        true,
                    )?;
                    self.zero_arity_or_wrong_arity_call(keyword_start, Some("parents"), desugared)
                } else if self.mode == ParserMode::Yq && self.matches_keyword("array_to_map") {
                    // #5458/#8287: yq's `array_to_map`: an array becomes a map keyed by index and
                    // a map keeps its entries, each with its null values skipped; a scalar is `{}`;
                    // inside yq's read-only context (`Context.DontAutoCreate`, e.g. `=` RHS), yq's
                    // `ireduce({}; .[$i | key] = $i)` refuses to create keys on `{}` and answers `{}`.
                    self.consume_keyword("array_to_map");
                    self.zero_arity_or_wrong_arity_call(
                        keyword_start,
                        Some("array_to_map"),
                        Expr::Builtin(Builtin::ArrayToMap),
                    )
                } else if self.mode == ParserMode::Yq
                    && self.matches_keyword("explode")
                    && self.keyword_is_called(keyword_start)
                {
                    // #5483: yq's `explode(f)`; jq's own `explode` is the nullary string builtin.
                    self.parse_shadowable_special_form(
                        keyword_start,
                        "explode",
                        Self::parse_explode_expr,
                    )
                } else if self.mode == ParserMode::Yq && self.matches_keyword("with") {
                    // #4206: yq's `with(path; update)`; not a jq form.
                    self.parse_shadowable_special_form(keyword_start, "with", Self::parse_with_expr)
                } else if self.matches_keyword("range") {
                    self.reject_unless_jq_extensions("range")?;
                    self.parse_shadowable_special_form(
                        keyword_start,
                        "range",
                        Self::parse_range_expr,
                    )
                } else if self.matches_keyword("first") {
                    self.parse_shadowable_special_form(
                        keyword_start,
                        "first",
                        Self::parse_first_expr,
                    )
                } else if self.matches_keyword("last") {
                    // #3560: yq has no `last` -- its lexer rejects the name in
                    // every form -- so it is gated like the rest of the jq-only
                    // surface (unlike `first`, which yq has its own operator for).
                    self.reject_unless_jq_extensions("last")?;
                    self.parse_shadowable_special_form(keyword_start, "last", Self::parse_last_expr)
                } else if self.matches_keyword("def") {
                    self.reject_unless_jq_extensions("def")?;
                    // Phase 9: Function definition
                    self.parse_without_yq_owner(Self::parse_def_expr)
                } else if self.matches_keyword("label") {
                    self.reject_unless_jq_extensions("label")?;
                    self.parse_without_yq_owner(Self::parse_label_expr)
                } else if self.matches_keyword("break") {
                    self.reject_unless_jq_extensions("break")?;
                    self.parse_break_expr()
                } else if self.at_yq_dangling_meta_assign() {
                    self.refuse_yq_dangling_meta_assign()
                } else {
                    // #2036: the shadow-check name is re-derived from
                    // `input` (`ident_text_at`), not read off whichever
                    // `Builtin` `try_parse_builtin` might return -- many
                    // arms consume their own argument list as part of
                    // recognizing the builtin (`ltrimstr(s)`), so the bare
                    // keyword text at `keyword_start` is the only reliable
                    // source for "what identifier was this," and is needed
                    // even on the `Err` arm below, where there is no
                    // `Builtin` at all yet to derive it from.
                    let name = self.ident_text_at(keyword_start).to_string();
                    let shadow_candidate = self.shadowable_defs.contains(&name);
                    match self.try_parse_builtin() {
                        Ok(Some(builtin)) => {
                            // #2110: a following `(<args>)` means this was
                            // actually a wrong-arity call, not a bare
                            // builtin reference -- `zero_arity_or_wrong_
                            // arity_call` rewinds and re-parses it as one
                            // instead of falling into postfix parsing,
                            // which would just reject the `(` as a stray
                            // token; it also applies postfix itself (e.g.
                            // `env.PATH`, `keys[0]`) on whichever `Expr` it
                            // ends up returning.
                            // A shadowed name may resolve to the user's definition, which
                            // `wrap_shadowable_call` reads back from the builtin's shape;
                            // leave that call as written.
                            let call = if shadow_candidate {
                                Expr::Builtin(builtin)
                            } else if self.mode == ParserMode::Yq {
                                yq_builtin_call(
                                    builtin,
                                    self.in_path_arg == 0,
                                    self.jq_extensions,
                                    &mut self.yq_key_context_seq,
                                )
                            } else {
                                bind_value_args(builtin)
                            };
                            self.zero_arity_or_wrong_arity_call(
                                keyword_start,
                                shadow_candidate.then_some(name.as_str()),
                                call,
                            )
                        }
                        // Not recognized as any builtin at all -- ordinary
                        // function call, unrelated to #2036 (a name never
                        // matched here never goes through the shadow path
                        // either way).
                        //
                        // #2237 review: postfix (`.field`/`[idx]`) should be
                        // applied to the resolved call here too, exactly like
                        // the `zero_arity_or_wrong_arity_call` branch above
                        // already does -- a pre-existing gap, not previously
                        // scoped to any wrong-arity fix: even a legitimately
                        // *defined* function call followed by postfix failed to
                        // parse at all before this (`def f(x): {a:x}; f(1).a`
                        // raised a raw "unexpected character '.'" instead of
                        // returning `1`, confirmed against jq 1.7.1). Also
                        // fixes the same gap for every wrong-arity call that
                        // reaches this branch via `Ok(None)` from
                        // `Self::try_parse_builtin` (`Self::parse_required_single_arg`'s
                        // rewind path -- `has`/`select`/`env`/...).
                        //
                        // jq mode only (review, round 2): yq mode's own
                        // merge-flag scan (`Self::scan_merge_flags`, called from
                        // the `*`/`*=` operator parsing) silently stops at the
                        // first unrecognized character rather than erroring,
                        // leaving it -- and anything after it -- for this exact
                        // fallback to parse as an ordinary expression. Applying
                        // postfix unconditionally here let a bare merge-flag
                        // remnant absorb a trailing `.field` the way `n.b`
                        // legitimately can as a plain identifier expression,
                        // producing a full (if semantically wrong-flag) parse
                        // where real yq's own lexer unconditionally rejects
                        // *any* non-flag content immediately after `*=`/`*` --
                        // confirmed live against yq v4.53.3, `.a *= n.b` (an
                        // ordinary, unrelated identifier reference, not even a
                        // merge-flag context) is *also* `lexer: invalid input
                        // text`. Real jq has no such restriction (`.a *=n .b`
                        // parses as `.a *= (n.b)` there, confirmed live, and
                        // only fails later at name resolution), so jq mode
                        // keeps the postfix fix. (The special forms of
                        // `parse_shadowable_special_form` take it in both modes, #5612: yq's
                        // lexer accepts a postfix after each of those it accepts at all.)
                        Ok(None) => {
                            // #2807: an arm that had already parsed its
                            // arguments when it found the boundary wrong
                            // resolved the call itself (postfix included)
                            // and parked it -- take it rather than
                            // re-parsing the same text.
                            if let Some(call) = self.wrong_arity_call.take() {
                                // #3038: an ordinary (if wrong-arity) function
                                // call is unconditionally a Term, regardless
                                // of what parsing its arguments left behind.
                                self.last_primary_is_term = true;
                                return Ok(call);
                            }
                            let call = self.parse_func_call_or_error()?;
                            if self.mode == ParserMode::Jq {
                                self.parse_postfix(call)
                            } else {
                                Ok(call)
                            }
                        }
                        // #2036: `try_parse_builtin` matched a keyword but
                        // failed parsing the argument shape it expects for
                        // it (e.g. `def ltrimstr(a;b): ...; ltrimstr(1;2)`
                        // -- real `ltrimstr/1`'s own parser only ever
                        // accepts exactly one argument). Confirmed live
                        // that real jq still lets this shadow
                        // (`ltrimstr(a;b)` is a real jq idiom, not an
                        // error): for a shadow candidate, the failure is
                        // not propagated -- see
                        // `retry_shadow_candidate_as_generic_call`'s own
                        // doc comment for the empty-parens and
                        // retry-budget safeguards this needs. A
                        // non-candidate name keeps today's behavior
                        // exactly: the parse error propagates unchanged.
                        //
                        // Postfix applied here (jq mode only), matching the
                        // `Ok(None)` arm's own #2237 fix just above -- this
                        // is the identical "ends up an ordinary generic
                        // call" shape, just reached via a failed builtin
                        // attempt instead of never matching one at all.
                        Err(e) => {
                            if shadow_candidate {
                                let call =
                                    self.retry_shadow_candidate_as_generic_call(keyword_start, e)?;
                                if self.mode == ParserMode::Jq {
                                    self.parse_postfix(call)
                                } else {
                                    Ok(call)
                                }
                            } else {
                                Err(e)
                            }
                        }
                    }
                }
            }

            Some(c) => Err(ParseError::new(
                format!("unexpected character '{c}', expected expression"),
                self.pos,
            )),
            None => Err(ParseError::new("unexpected end of input", self.pos)),
        }?;
        self.last_primary_is_term = true;
        Ok(result)
    }

    /// Parse an if-then-else expression.
    /// Syntax: if COND then THEN elif COND then THEN else ELSE end
    fn parse_if_expr(&mut self) -> Result<Expr, ParseError> {
        self.consume_keyword("if");
        self.skip_ws();

        // Parse condition
        let cond = self.parse_expr()?;
        self.skip_ws();

        // Expect 'then'
        if !self.matches_keyword("then") {
            return Err(ParseError::new("expected 'then'", self.pos));
        }
        self.consume_keyword("then");
        self.skip_ws();

        // Parse then branch
        let then_branch = self.parse_expr()?;
        self.skip_ws();

        // Parse elif/else/end
        let else_branch = self.parse_else_branch()?;

        Ok(Expr::If {
            cond: Box::new(cond),
            then_branch: Box::new(then_branch),
            else_branch: Box::new(else_branch),
        })
    }

    /// Parse the else branch of an if expression (handles elif chaining).
    fn parse_else_branch(&mut self) -> Result<Expr, ParseError> {
        if self.matches_keyword("elif") {
            // elif is desugared to nested if
            self.consume_keyword("elif");
            self.skip_ws();

            let cond = self.parse_expr()?;
            self.skip_ws();

            if !self.matches_keyword("then") {
                return Err(ParseError::new("expected 'then'", self.pos));
            }
            self.consume_keyword("then");
            self.skip_ws();

            let then_branch = self.parse_expr()?;
            self.skip_ws();

            let else_branch = self.parse_else_branch()?;

            Ok(Expr::If {
                cond: Box::new(cond),
                then_branch: Box::new(then_branch),
                else_branch: Box::new(else_branch),
            })
        } else if self.matches_keyword("else") {
            self.consume_keyword("else");
            self.skip_ws();

            let else_branch = self.parse_expr()?;
            self.skip_ws();

            if !self.matches_keyword("end") {
                return Err(ParseError::new("expected 'end'", self.pos));
            }
            self.consume_keyword("end");

            Ok(else_branch)
        } else if self.matches_keyword("end") {
            // jq 1.7 defines `if A then B end` as `if A then B else . end`.
            self.consume_keyword("end");
            Ok(Expr::Identity)
        } else {
            Err(ParseError::new(
                "expected 'elif', 'else', or 'end'",
                self.pos,
            ))
        }
    }

    /// Parse a try-catch expression.
    /// Syntax: try EXPR catch HANDLER
    ///         try EXPR                 (catch is implicit, suppresses errors)
    fn parse_try_expr(&mut self) -> Result<Expr, ParseError> {
        self.consume_keyword("try");
        self.skip_ws();

        // Parse the expression to try
        let mut expr = self.parse_primary()?;
        let ended_generic_optional = self.last_primary_ended_generic_optional;
        self.skip_ws();

        // This rejection is scoped to a *bare* generic-optional body (no
        // `as` follows below) -- see #3371's own doc comment just below for
        // why an `as`-chain's body gets no such restriction, confirmed live
        // against jq 1.7.1. `self.matches_keyword("catch")` here already
        // returns false whenever `as` is next instead, so this never needs
        // its own extra guard against that case.
        if self.mode == ParserMode::Jq && ended_generic_optional && self.matches_keyword("catch") {
            return Err(ParseError::new(
                "syntax error, unexpected 'catch' after generic '?' (parenthesize the optional body)",
                self.pos,
            ));
        }

        // #3371: real jq classifies `Term "as" Patterns '|' Exp` as itself a
        // Term production, not an Exp-level operator like bare `|`/`,` --
        // confirmed live against jq 1.7.1: `try .a | .+1 catch .` and
        // `try 1,2 catch .` both still raise "unexpected catch" (a bare pipe
        // or comma is never part of try's own un-parenthesized body), but
        // `try .a as $x | length? catch .` succeeds (`1`), and chained
        // bindings do too (`try .a as $x | .b as $y | ($x+$y) catch .`).
        // So unlike a bare `|`/`,`, an `as` binding here has to be consumed
        // as part of *this* term, the same way `parse_binding` consumes one
        // above the comma level -- looped, since each binding's own body can
        // itself start with another `Term "as" ...`.
        //
        // Notably, the generic-`?`-before-`catch` rejection above does NOT
        // extend into an as-chain's own body: `try .a as $x | (1/0)? catch
        // "c"` compiles and runs (empty output -- the `?` suppresses the
        // error before `catch` is ever reached) on jq 1.7.1, even though the
        // bare `try (1/0)? catch "c"` shape is rejected. Real jq's own
        // grammar draws this line by nonterminal (`Exp '?'` directly under
        // `try`, vs. nested inside `Term "as" Patterns '|' Exp`'s own `Exp`),
        // not by "does the body end in a suppressed generic optional" --
        // so this loop applies no equivalent check to what it consumes.
        while self.mode == ParserMode::Jq && self.matches_keyword("as") {
            self.require_term_before_as()?;
            self.consume_keyword("as");
            self.skip_ws();
            expr = self.parse_as_pattern(expr)?;
            // The same non-associative rule as `bind_as_if_present`: this
            // loop is that function's `try`-body twin (#3397).
            self.reject_non_associative_after_binding()?;
        }

        // Check for optional catch
        let catch = if self.matches_keyword("catch") {
            self.consume_keyword("catch");
            self.skip_ws();
            // #3397: a Term-level `as` scopes inside the handler in jq mode.
            let handler = self.parse_primary()?;
            Some(Box::new(self.bind_as_if_present(handler, 1)?))
        } else {
            None
        };

        Ok(Expr::Try {
            expr: Box::new(expr),
            catch,
        })
    }

    /// Parse an error expression.
    /// Syntax: error
    ///         error(MESSAGE)
    fn parse_error_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("error");
        self.skip_ws();

        // Check for optional message in parentheses
        let msg = if self.peek() == Some('(') {
            self.next();
            self.skip_ws();
            let msg_expr = self.parse_expr()?;
            self.skip_ws();
            // #2036 review round 2: unlike the other 7 shadowable special
            // forms (until/limit/while/repeat/range/first/last), this arm
            // used to propagate `Err` straight from `expect` for a
            // wrong-arity `error(a;b)` call, relying on
            // `parse_shadowable_special_form`'s own
            // `retry_shadow_candidate_as_generic_call` fallback to recover
            // it as a generic call. That fallback re-parses
            // `input[start_pos..]` from scratch *in addition to* the
            // `parse_expr()` call just above, which had already fully (and,
            // for a nested wrong-arity shadow candidate,
            // recursively-and-also-retried) parsed the same content --
            // doubling the parse work at every nesting level and exhausting
            // `shadow_retry_budget` at a depth as shallow as 7 for a
            // legitimate, non-adversarial nested `def error(a;b): ...`
            // shadow. Matching #2110/#2237's own internal-rewind pattern
            // here (`rewind_to_wrong_arity_call`, via
            // `expect_or_wrong_arity`, #2391) instead removes this arm from
            // that fallback path entirely, exactly as it already does for
            // the other 7 forms.
            // #2686: hand the parsed `msg_expr` over instead of rewinding.
            if self.peek() != Some(')') {
                return self.wrong_arity_or_expect(start_pos, ')', vec![msg_expr]);
            }
            self.next();
            Some(Box::new(msg_expr))
        } else {
            // yq has `error(msg)` but no bare `error`, which it refuses at parse (#9061).
            self.reject_unless_jq_extensions_at("bare error", start_pos)?;
            None
        };

        // #3487: jq's `def error(msg): msg|error;` -- a failure raised after `msg` reaches a
        // `?//` in it, which an `Expr::Error` that evaluates `msg` once cannot see.
        // A shadowed `error` is left as written, for the reason `try_parse_builtin`'s
        // caller gives.
        Ok(match msg {
            Some(msg)
                if !self.shadowable_defs.contains("error")
                    && contains_retrying_pattern_bind(&msg) =>
            {
                Expr::Pipe(vec![*msg, Expr::Error(None)].into())
            }
            msg => Expr::Error(msg),
        })
    }

    /// A `reduce`/`foreach` source. jq's grammar makes it a `Term` (`reduce
    /// Term as Patterns (...)`), so in jq mode it is parsed as one: which also
    /// leaves the fold's own `as` alone, where the Term-level binding
    /// ([`Self::bind_as_if_present`], #3397) would otherwise take it, and
    /// refuses the non-Term sources jq refuses (`reduce 1 + 2 as $x ...`).
    /// yq's lexer takes an alternative-level expression.
    fn parse_fold_source(&mut self) -> Result<Expr, ParseError> {
        if self.mode == ParserMode::Jq {
            self.parse_primary()
        } else {
            self.parse_alternative()
        }
    }

    /// Parse a reduce expression.
    /// Syntax: reduce EXPR as $VAR (INIT; UPDATE)
    fn parse_reduce_expr(&mut self) -> Result<Expr, ParseError> {
        self.consume_keyword("reduce");
        self.skip_ws();

        // Parse the source, stopping before the fold's own 'as'
        let input = self.parse_fold_source()?;
        self.skip_ws();

        // Expect 'as'
        if !self.matches_keyword("as") {
            return Err(ParseError::new("expected 'as'", self.pos));
        }
        self.require_term_before_as()?;
        self.consume_keyword("as");
        self.skip_ws();

        // Parse binding pattern -- a bare `$var`, a full destructuring
        // pattern (#1201), or `?//`-separated alternatives (#1365; the
        // evaluator side retries an errored UPDATE with the accumulator
        // rolled back to its pre-UPDATE value, see `eval_reduce`).
        let patterns = self.parse_pattern_alternatives()?;

        // Parse (init; update)
        self.expect('(')?;
        self.skip_ws();
        let init = self.parse_expr()?;
        self.skip_ws();
        self.expect(';')?;
        self.forget_yq_semicolon();
        self.skip_ws();
        let update = self.parse_expr()?;
        self.skip_ws();
        self.expect(')')?;

        Ok(Expr::Reduce {
            input: Box::new(input),
            patterns,
            init: Box::new(init),
            update: Box::new(update),
        })
    }

    /// Parse a foreach expression.
    /// Syntax: foreach EXPR as $VAR (INIT; UPDATE) or foreach EXPR as $VAR (INIT; UPDATE; EXTRACT)
    fn parse_foreach_expr(&mut self) -> Result<Expr, ParseError> {
        self.consume_keyword("foreach");
        self.skip_ws();

        // Parse the source, stopping before the fold's own 'as'
        let input = self.parse_fold_source()?;
        self.skip_ws();

        // Expect 'as'
        if !self.matches_keyword("as") {
            return Err(ParseError::new("expected 'as'", self.pos));
        }
        self.require_term_before_as()?;
        self.consume_keyword("as");
        self.skip_ws();

        // Parse binding pattern -- a bare `$var`, a full destructuring
        // pattern (#1201), or `?//`-separated alternatives (#1365; see
        // `eval_reduce`'s doc comment for the accumulator-rollback retry
        // semantics `eval_foreach` shares).
        let patterns = self.parse_pattern_alternatives()?;

        // Parse (init; update[; extract])
        self.expect('(')?;
        self.skip_ws();
        let init = self.parse_expr()?;
        self.skip_ws();
        self.expect(';')?;
        self.forget_yq_semicolon();
        self.skip_ws();
        let update = self.parse_expr()?;
        self.skip_ws();

        // Optional extract expression
        let extract = if self.peek() == Some(';') {
            self.next();
            self.forget_yq_semicolon();
            self.skip_ws();
            Some(Box::new(self.parse_expr()?))
        } else {
            None
        };
        self.skip_ws();
        self.expect(')')?;

        Ok(Expr::Foreach {
            input: Box::new(input),
            patterns,
            init: Box::new(init),
            update: Box::new(update),
            extract,
        })
    }

    /// Parse a limit expression.
    /// Syntax: limit(N; EXPR)
    /// #2237: a wrong-arity call (no `(` at all, or a 3rd `;`-separated
    /// argument) rewinds to `start_pos` and delegates to
    /// [`Self::rewind_to_wrong_arity_call`], jq mode only -- see that
    /// function's own doc comment.
    fn parse_limit_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("limit");
        self.skip_ws();
        if let Err(early) = self.expect_or_wrong_arity('(', start_pos) {
            return early;
        }
        self.next();
        self.skip_ws();
        // #2863: count arguments use the same full grammar as ordinary calls.
        // Parsing a comma here avoids retrying a shadowed call from scratch.
        let n = self.parse_expr()?;
        self.skip_ws();
        // Only `)` identifies a missing second argument. Other malformed
        // separators retain the natural `expect(';')` error below.
        if self.peek() == Some(')') && self.mode == ParserMode::Jq {
            // #2686: `n` is already parsed; `wrong_arity_call_from_parsed`
            // closes on the `)` we are sitting on and yields `limit/1`.
            return self.wrong_arity_call_from_parsed(start_pos, vec![n]);
        }
        self.expect(';')?;
        self.forget_yq_semicolon();
        self.skip_ws();
        let expr = self.parse_expr()?;
        self.skip_ws();
        // #2686: both arguments are in hand -- see `wrong_arity_or_expect`.
        if self.peek() != Some(')') {
            return self.wrong_arity_or_expect(start_pos, ')', vec![n, expr]);
        }
        self.next();

        Ok(Expr::Limit {
            n: Box::new(n),
            expr: Box::new(expr),
        })
    }

    /// Parse yq's `filter(f)` (#4213): the children of the node that satisfy `f`, as an array --
    /// `[.[] | select(f)]`. A scalar has no children, so it answers `[]`.
    fn parse_filter_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("filter");
        let Some(condition) = self.parse_required_single_arg(start_pos)? else {
            return Err(ParseError::new("filter expects one argument", start_pos));
        };
        // A builtin of its own, not the array it evaluates as: yq runs `filter` once per node of its
        // context, so over an empty one it answers nothing, where an array construction answers `[]`
        // once (#7171).
        Ok(Expr::Builtin(Builtin::Filter(Box::new(Expr::Array(
            Box::new(Expr::pipe(vec![
                Expr::Iterate,
                Expr::Builtin(Builtin::Select(Box::new(condition))),
            ])),
        )))))
    }

    /// Parse yq's `collect(f)` (#4213): `[f]`.
    fn parse_collect_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("collect");
        let Some(body) = self.parse_required_single_arg(start_pos)? else {
            return Err(ParseError::new("collect expects one argument", start_pos));
        };
        Ok(Expr::Array(Box::new(body)))
    }

    /// yq's operator spelling of an `@` encoder at the cursor (`to_csv` / `tocsv`, `to_tsv` /
    /// `totsv`, `to_props` / `toprops`, #6985), with the format it names: yq mode only, and not when
    /// the program defines the name.
    fn yq_encoder_operator(&self) -> Option<(&'static str, FormatType)> {
        if self.mode != ParserMode::Yq {
            return None;
        }
        let found = if self.matches_keyword("to_csv") {
            ("to_csv", FormatType::Csv)
        } else if self.matches_keyword("to_tsv") {
            ("to_tsv", FormatType::Tsv)
        } else if self.matches_keyword("to_props") {
            ("to_props", FormatType::Props)
        } else {
            return None;
        };
        (!self.shadowable_defs.contains(found.0)).then_some(found)
    }

    /// yq's codec operators at the cursor (`from_props`, `from_csv`, `from_tsv`, `from_xml`,
    /// `to_xml` and their other spellings, #6998), with the codec each names: yq mode only, and not
    /// when the program defines the name.
    fn yq_codec_operator(&self) -> Option<(&'static str, TextCodec)> {
        if self.mode != ParserMode::Yq {
            return None;
        }
        let found = if self.matches_keyword("from_props") {
            ("from_props", TextCodec::FromProps)
        } else if self.matches_keyword("from_csv") {
            ("from_csv", TextCodec::FromCsv)
        } else if self.matches_keyword("from_tsv") {
            ("from_tsv", TextCodec::FromTsv)
        } else if self.matches_keyword("from_xml") {
            ("from_xml", TextCodec::FromXml)
        } else if self.matches_keyword("to_xml") {
            // `to_xml` indents by two whatever `-I` says.
            ("to_xml", TextCodec::ToXml(2))
        } else {
            return None;
        };
        (!self.shadowable_defs.contains(found.0)).then_some(found)
    }

    /// The `(N)` of yq's `to_json(N)`, `to_yaml(N)` and `to_xml(N)`, `None` with no `(`. `N` must
    /// be a non-negative integer literal: yq's parser rejects any other argument.
    fn parse_yq_indent_argument(&mut self) -> Result<Option<usize>, ParseError> {
        // The `(` must follow the name directly: yq reads `to_json (2)` as `to_json` and a stray
        // parenthesised `2`, and rejects it. Empty parentheses are left for
        // [`Self::read_after_yq_bare_operator`], which handles them and any traversal after them.
        if empty_parens_len(&self.input[self.pos..]).is_some() {
            return Ok(None);
        }
        Ok(if self.peek() == Some('(') {
            self.next();
            // No whitespace inside the parentheses either: `to_json( 2 )` is `bad expression`.
            let digits_start = self.pos;
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.next();
            }
            let digits = &self.input[digits_start..self.pos];
            // #9069: a literal yq's lexer cannot read is refused for that first, in range of a
            // `usize` or not (`to_json(9223372036854775808)`).
            if let Some(error) = yq_number_token_out_of_range(self.input, digits_start) {
                return Err(error);
            }
            let bad = || {
                ParseError::new(
                    "bad expression, please check expression syntax".to_string(),
                    digits_start,
                )
            };
            if digits.is_empty() || self.peek() != Some(')') {
                return Err(bad());
            }
            self.next();
            let n = digits.parse::<usize>().map_err(|_| bad())?;
            // An indent is written once per nesting level; an absurd one is an allocation, not a
            // request (yq itself would exhaust memory on it).
            if n > MAX_TO_TEXT_INDENT {
                return Err(ParseError::new(
                    format!("the indent {n} is past the limit of {MAX_TO_TEXT_INDENT}"),
                    digits_start,
                ));
            }
            Some(n)
        } else {
            None
        })
    }

    /// yq's `flatten(N)` takes bare digits: `(` directly after the name, the digits and `)`,
    /// with no space or expression between (#10284). `parent(N)` is the same, and `signed`
    /// lets it take one `-` before the digits (#10289). The cursor is on the `(`, which the
    /// name ended at `name_end`; it is left there for the ordinary read of the argument.
    fn check_yq_literal_argument(&self, name_end: usize, signed: bool) -> Result<(), ParseError> {
        let digits_start = self.pos + 1;
        let rest = &self.input[digits_start..];
        let unsigned = rest.strip_prefix('-').filter(|_| signed).unwrap_or(rest);
        let after = unsigned.trim_start_matches(|c: char| c.is_ascii_digit());
        // A literal yq's lexer cannot read is refused for that first, as for `to_json(N)`.
        if let Some(error) = yq_number_token_out_of_range(self.input, digits_start) {
            return Err(error);
        }
        if self.pos == name_end && after.len() < unsigned.len() && after.starts_with(')') {
            return Ok(());
        }
        Err(ParseError::new(
            "bad expression, please check expression syntax".to_string(),
            digits_start,
        ))
    }

    /// yq's `to_json` / `to_json(N)` and `to_yaml` / `to_yaml(N)` (#4206). `N` must be a
    /// non-negative integer literal: yq's parser rejects any other argument (`to_json(.a)`,
    /// `to_json(2+2)`, `to_json(-1)`) as `bad expression`.
    fn parse_yq_to_text_operator(&mut self) -> Result<Expr, ParseError> {
        let json = self.matches_keyword("to_json") || self.matches_keyword("tojson");
        self.consume_keyword(if self.matches_keyword("to_json") {
            "to_json"
        } else if self.matches_keyword("tojson") {
            "tojson"
        } else if self.matches_keyword("toyaml") {
            "toyaml"
        } else {
            "to_yaml"
        });
        let indent = self.parse_yq_indent_argument()?;
        let expr = Expr::Format(match (json, indent) {
            (true, n) => FormatType::YqJson(n.unwrap_or(2)),
            (false, None) => FormatType::Yaml,
            (false, Some(n)) => FormatType::YqYaml(n),
        });
        if indent.is_none() {
            self.parse_postfix(expr)
        } else {
            Ok(expr)
        }
    }

    /// Whether the keyword at `start` is followed, past any whitespace, by `(`: a call with
    /// arguments, not the bare name.
    fn keyword_is_called(&mut self, start: usize) -> bool {
        let saved = self.pos;
        self.pos = start;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            self.next();
        }
        self.skip_ws();
        let called = self.peek() == Some('(');
        self.pos = saved;
        called
    }

    /// Parse yq's `explode(f)` (#5483): every alias in the nodes `f` selects, and in their
    /// descendants, becomes a copy of its anchor's node, the anchors there go, and a `<<` merge is
    /// expanded.
    ///
    /// A write that clears the anchor *and* the alias mark of those nodes already does exactly that:
    /// the aliases that named a cleared anchor are written out as the nodes they stood for
    /// (`enforce_anchor_soundness`), an alias node that is cleared itself prints as its value, and a
    /// write materializes merges. So this is `(f | ..) anchor = ""`, with `..` alone for `.`.
    ///
    /// Where it differs from yq, all of it in the YAML text and none in the data: an alias outside
    /// `f` that named an anchor `f` cleared is written as its value (yq writes a `*name` it cannot
    /// read back), and a write expands every merge in the document, not only those under `f`.
    fn parse_explode_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("explode");
        self.skip_ws();
        if let Err(early) = self.expect_or_wrong_arity('(', start_pos) {
            return early;
        }
        self.next();
        self.skip_ws();
        let target = self.parse_expr()?;
        self.skip_ws();
        if self.peek() != Some(')') {
            return self.wrong_arity_or_expect(start_pos, ')', vec![target]);
        }
        self.next();
        // `(f | ..) anchor = ""`: the write that clears the anchor and the alias mark of every node
        // under the ones `f` selects. `explode(.)` and `explode(..)` select the whole document, where
        // `..` alone is the same nodes without a second walk under each one.
        let mut inner = &target;
        while let Expr::Paren(expr) = inner {
            inner = expr;
        }
        let selected = if matches!(inner, Expr::Identity | Expr::RecursiveDescent) {
            Expr::RecursiveDescent
        } else {
            Expr::pipe(vec![target, Expr::RecursiveDescent])
        };
        Ok(Expr::MetaAssign {
            target: Box::new(Expr::Paren(Box::new(selected))),
            slot: MetaSlot::Explode,
            value: Box::new(Expr::Literal(Literal::String("".into()))),
            is_update: false,
        })
    }

    /// Parse yq's `with(path; update)` (#4206): `path` is the nodes to work on and `update` runs
    /// with each as its context. Only an assignment inside `update` takes effect -- yq discards
    /// the value of any other expression (`[1,2] | with(.[]; . + 1)` is `[1,2]`), and creates a
    /// missing path the way `|=` does (`with(.z; .b = 2)` adds `z: {b: 2}`). So an update that
    /// is built from assignments is `path |= update`, and anything else leaves the nodes as
    /// they are.
    fn parse_with_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("with");
        self.skip_ws();
        if let Err(early) = self.expect_or_wrong_arity('(', start_pos) {
            return early;
        }
        self.next();
        self.skip_ws();
        // #5460/#9369: a path argument, so a kept key after a `+`/`*` head reads as the dotless
        // bracket step it was.
        let path = Self::fold_sum_or_merge_key(self.parse_expr()?, true);
        self.skip_ws();
        if matches!(path, Expr::Comma(_)) {
            return Err(ParseError::new(
                "with must be given a block (;), got UNION instead",
                self.pos,
            ));
        }
        self.expect(';')?;
        self.skip_ws();
        let update = self.parse_expr()?;
        self.skip_ws();
        // yq accepts more arguments and ignores all but the path: `with(.a; . = 7; . = 8)`
        // answers the input untouched, having evaluated `.a` (#4327).
        if self.peek() == Some(';') {
            while self.peek() == Some(';') {
                self.next();
                self.skip_ws();
                self.parse_expr()?;
                self.skip_ws();
            }
            self.expect(')')?;
            return Ok(with_discarded_stage(&path));
        }
        if self.peek() != Some(')') {
            return self.wrong_arity_or_expect(start_pos, ')', vec![path, update]);
        }
        self.next();
        Ok(finish_with(
            path,
            &update,
            self.metadata_by_select,
            self.own_key_writes,
        ))
    }

    /// Parse `JOIN($idx; idx_expr)`, `JOIN($idx; stream; idx_expr)` or
    /// `JOIN($idx; stream; idx_expr; join_expr)` (#3046).
    ///
    /// jq defines all three in `builtin.jq`, so they desugar to exactly those
    /// definitions ([`join_expr`]) rather than getting evaluator arms of
    /// their own. A wrong arity rewinds jq-mode-only, as
    /// [`Self::parse_limit_expr`] does.
    fn parse_join_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("JOIN");
        self.skip_ws();
        if let Err(early) = self.expect_or_wrong_arity('(', start_pos) {
            return early;
        }
        self.next();
        let mut args = Vec::new();
        loop {
            self.skip_ws();
            args.push(self.parse_expr()?);
            self.skip_ws();
            match self.peek() {
                Some(';') if args.len() < 4 => {
                    self.next();
                }
                Some(')') if args.len() >= 2 => {
                    self.next();
                    return Ok(join_expr(args));
                }
                Some(')') if self.mode == ParserMode::Jq => {
                    return self.wrong_arity_call_from_parsed(start_pos, args);
                }
                // `wrong_arity_or_expect` needs a character that is not
                // next: a `)` after one argument (`JOIN(.)`) wants a `;`,
                // and a `;` after four wants the `)` (#9049).
                _ => {
                    let expected = if args.len() < 2 { ';' } else { ')' };
                    return self.wrong_arity_or_expect(start_pos, expected, args);
                }
            }
        }
    }

    /// Parse an until expression.
    /// Syntax: until(COND; UPDATE)
    ///
    /// #2237: a wrong-arity call rewinds jq-mode-only, same as
    /// [`Self::parse_limit_expr`].
    fn parse_until_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("until");
        self.skip_ws();
        if let Err(early) = self.expect_or_wrong_arity('(', start_pos) {
            return early;
        }
        self.next();
        self.skip_ws();
        let cond = self.parse_expr()?;
        self.skip_ws();
        // #2686: `until(a)` -- one argument parsed, no rewind needed.
        if self.peek() != Some(';') {
            return self.wrong_arity_or_expect(start_pos, ';', vec![cond]);
        }
        self.next();
        self.forget_yq_semicolon();
        self.skip_ws();
        let update = self.parse_expr()?;
        self.skip_ws();
        // #2686: `until(a;b;c)` -- the shape that measured 18 s at depth 24.
        if self.peek() != Some(')') {
            return self.wrong_arity_or_expect(start_pos, ')', vec![cond, update]);
        }
        self.next();

        Ok(Expr::Until {
            cond: Box::new(cond),
            update: Box::new(update),
        })
    }

    /// Parse a while expression.
    /// Syntax: while(COND; UPDATE)
    ///
    /// #2237: a wrong-arity call rewinds jq-mode-only, same as
    /// [`Self::parse_limit_expr`].
    fn parse_while_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("while");
        self.skip_ws();
        if let Err(early) = self.expect_or_wrong_arity('(', start_pos) {
            return early;
        }
        self.next();
        self.skip_ws();
        let cond = self.parse_expr()?;
        self.skip_ws();
        // #2686: same two shapes as `parse_until_expr`.
        if self.peek() != Some(';') {
            return self.wrong_arity_or_expect(start_pos, ';', vec![cond]);
        }
        self.next();
        self.forget_yq_semicolon();
        self.skip_ws();
        let update = self.parse_expr()?;
        self.skip_ws();
        if self.peek() != Some(')') {
            return self.wrong_arity_or_expect(start_pos, ')', vec![cond, update]);
        }
        self.next();

        Ok(Expr::While {
            cond: Box::new(cond),
            update: Box::new(update),
        })
    }

    /// Parse a repeat expression.
    /// Syntax: repeat(EXPR)
    ///
    /// #2237: a wrong-arity call rewinds jq-mode-only, same as
    /// [`Self::parse_limit_expr`].
    fn parse_repeat_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("repeat");
        self.skip_ws();
        if let Err(early) = self.expect_or_wrong_arity('(', start_pos) {
            return early;
        }
        self.next();
        self.skip_ws();
        let expr = self.parse_expr()?;
        self.skip_ws();
        // #2686: `repeat(a;b)` -- the parsed `expr` is the call's first arg.
        if self.peek() != Some(')') {
            return self.wrong_arity_or_expect(start_pos, ')', vec![expr]);
        }
        self.next();

        Ok(Expr::Repeat(Box::new(expr)))
    }

    /// Parse a first expression.
    /// Syntax: first or first(expr)
    ///
    /// In yq mode `first(f)` is not jq's first output of `f` but yq's first child for which `f`
    /// is truthy, so it is built as `first(.[]? | select(f))` (#2377).
    ///
    /// #2237: bare `first` (0 args) is already valid syntax
    /// (`Builtin::First`), so the only wrong-arity shape here is a 2nd
    /// `;`-separated argument (`first(1;2)`), which rewinds jq-mode-only,
    /// same as [`Self::parse_limit_expr`].
    fn parse_first_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("first");
        self.skip_ws();
        if self.peek() == Some('(') {
            self.next();
            self.skip_ws();
            let expr = self.parse_expr()?;
            self.skip_ws();
            // #2686: `first(a;b)` -- one argument already parsed.
            if self.peek() != Some(')') {
                return self.wrong_arity_or_expect(start_pos, ')', vec![expr]);
            }
            self.next();
            if self.mode == ParserMode::Yq {
                // #2377: yq's `first(f)` is not jq's "first output of f" -- it is the first
                // child of the context for which `f` is truthy, i.e. `first(.[] | select(f))`,
                // with the child's path (so `first(f) |= x`, `path` and `key` follow).
                return Ok(Expr::FirstExpr(Box::new(Expr::pipe(vec![
                    Expr::Optional(Box::new(Expr::Iterate)),
                    Expr::Builtin(Builtin::Select(Box::new(expr))),
                ]))));
            }
            Ok(Expr::FirstExpr(Box::new(expr)))
        } else if let (ParserMode::Yq, Some(owner)) = (self.mode, self.yq_minus_owner) {
            Err(yq_bare_first_after_operand(self.input, owner, start_pos))
        } else {
            Ok(Expr::Builtin(Builtin::First))
        }
    }

    /// Parse a last expression.
    /// Syntax: last or last(expr)
    ///
    /// #2237: same shape and fix as [`Self::parse_first_expr`].
    fn parse_last_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("last");
        self.skip_ws();
        if self.peek() == Some('(') {
            self.next();
            self.skip_ws();
            let expr = self.parse_expr()?;
            self.skip_ws();
            // #2686: same shape as `parse_first_expr`.
            if self.peek() != Some(')') {
                return self.wrong_arity_or_expect(start_pos, ')', vec![expr]);
            }
            self.next();
            Ok(Expr::LastExpr(Box::new(expr)))
        } else {
            Ok(Expr::Builtin(Builtin::Last))
        }
    }

    /// Parse a range expression.
    /// Syntax: range(N) or range(A; B) or range(A; B; STEP)
    ///
    /// A wrong-arity call -- bare `range` (no `(` at all), or a 4th
    /// `;`-separated argument -- rewinds to `start_pos` (jq mode only, same
    /// carve-out as [`Self::zero_arity_or_wrong_arity_call`]/
    /// [`Self::parse_required_single_arg`]) and delegates to
    /// [`Self::parse_func_call_or_error`] so #1473/#2037's resolver reports
    /// "range/N is not defined" instead of a raw parser rejection (#2237).
    fn parse_range_expr(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        self.consume_keyword("range");
        self.skip_ws();
        if let Err(early) = self.expect_or_wrong_arity('(', start_pos) {
            return early;
        }
        self.next();
        self.skip_ws();
        let first = self.parse_expr()?;
        self.skip_ws();

        if self.peek() == Some(')') {
            // range(N) - from 0 to N
            self.next();
            let range = Expr::Range {
                from: Box::new(Expr::Literal(Literal::Int(0))),
                to: Some(Box::new(first)),
                step: None,
            };
            // #2036 review round 2: wrapped in `Paren` -- but *only* when
            // "range" is a shadow candidate at all (i.e. only on the path
            // `wrap_shadowable_call` will actually consult) -- so this 1-arg
            // form stays distinguishable there from a genuine 2-arg
            // `range(0; N)` call, which desugars to the exact same `Range {
            // from: Literal(0), .. }` shape otherwise. Needed for
            // `builtin_fallback_arity`/`_into_args` (`resolve.rs`) to report
            // the correct real arity (1, not 2) in that case -- confirmed
            // live before this fix: `def range(a;b): "s"; range(5)` wrongly
            // shadowed at arity 2, and `def range(a): "s"; range(5)` wrongly
            // failed to shadow at arity 1.
            //
            // An earlier version of this fix wrapped unconditionally,
            // regardless of whether "range" was ever a shadow candidate --
            // `Paren` is a transparent no-op at *evaluation*, but it is a
            // real, observable change to the parsed `Expr` shape, and broke
            // `walk::tests::map_subexprs_preserves_field_order_three_or_more_children`'s
            // pre-existing expectation that a plain `range(.a)` (no `def`
            // anywhere in the filter) parses straight to `Expr::Range`, not
            // `Expr::Paren(Range(..))`. Gating on `shadowable_defs` keeps
            // the parsed shape identical to before this issue's fix for
            // every filter with no `def` of "range" in it at all -- the
            // overwhelming majority of `range(N)` call sites.
            if self.shadowable_defs.contains("range") {
                return Ok(Expr::Paren(Box::new(range)));
            }
            return Ok(range);
        }

        self.expect(';')?;
        self.skip_ws();
        let second = self.parse_expr()?;
        self.skip_ws();

        if self.peek() == Some(')') {
            // range(A; B)
            self.next();
            return Ok(Expr::Range {
                from: Box::new(first),
                to: Some(Box::new(second)),
                step: None,
            });
        }

        self.expect(';')?;
        self.skip_ws();
        let step = self.parse_expr()?;
        self.skip_ws();
        // #2686: `range(a;b;c;d)` -- all three parsed args handed over.
        if self.peek() != Some(')') {
            return self.wrong_arity_or_expect(start_pos, ')', vec![first, second, step]);
        }
        self.next();

        Ok(Expr::Range {
            from: Box::new(first),
            to: Some(Box::new(second)),
            step: Some(Box::new(step)),
        })
    }

    // =========================================================================
    // Phase 9: Variables & Definitions
    // =========================================================================

    /// Parse a pattern for destructuring.
    /// Patterns can be:
    /// - `$var` - simple variable binding
    /// - `{key: $var, ...}` - object destructuring
    /// - `[$first, $second, ...]` - array destructuring
    ///
    /// Only `$var` is yq's: its `as` takes a variable name and nothing else (#5433), so
    /// the two destructuring forms are gated behind `--jq-extensions` in yq mode.
    fn parse_pattern(&mut self) -> Result<Pattern, ParseError> {
        if self.pattern_depth == 0 {
            self.pattern_computed_keys = 0;
        }
        self.pattern_depth += 1;
        let result = if self.pattern_depth > MAX_PATTERN_DEPTH {
            Err(ParseError::new(
                format!("pattern nesting exceeds depth limit of {MAX_PATTERN_DEPTH}"),
                self.pos,
            ))
        } else {
            self.parse_pattern_inner()
        };
        self.pattern_depth -= 1;
        result
    }

    /// One more computed key in the pattern being parsed; see
    /// [`MAX_PATTERN_COMPUTED_KEYS`].
    fn count_pattern_computed_key(&mut self) -> Result<(), ParseError> {
        self.pattern_computed_keys += 1;
        if self.pattern_computed_keys > MAX_PATTERN_COMPUTED_KEYS {
            return Err(ParseError::new(
                format!("pattern holds more than {MAX_PATTERN_COMPUTED_KEYS} computed keys"),
                self.pos,
            ));
        }
        Ok(())
    }

    /// An object pattern's string key, if one is at the cursor: jq's `String ':' Pattern`, a plain
    /// or interpolated string, or in jq mode a format-prefixed one (`{@base64 "c": $c}`, #7456).
    /// A string with no interpolation is a literal key (the format never runs on it); one with
    /// `\(...)` is a computed key. `None`, with the cursor where it was, for anything else.
    #[inline(never)]
    fn parse_pattern_string_key(&mut self) -> Result<Option<ObjectKey>, ParseError> {
        let key = match self.peek() {
            Some('"') => self.parse_string_or_interpolation()?,
            Some('@') => match self.try_parse_interpolated_key()? {
                Some(key) => key,
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        Ok(Some(match key {
            Expr::Literal(Literal::String(s)) => ObjectKey::Literal(s.into_string()),
            interpolated => {
                self.count_pattern_computed_key()?;
                ObjectKey::Expr(Box::new(interpolated))
            }
        }))
    }

    /// The real `parse_pattern` body, entered only through the depth-checked
    /// wrapper above -- every recursive call goes back through
    /// `self.parse_pattern()`, not this function, so the depth counter sees
    /// every nesting level.
    fn parse_pattern_inner(&mut self) -> Result<Pattern, ParseError> {
        self.skip_ws();
        match self.peek() {
            Some('$') => {
                // Simple variable: $var
                let sigil_offset = self.pos;
                self.next();
                let name = self.parse_variable_name()?;
                self.reject_loc_as_binding_name(
                    &name,
                    Some("BINDING or '[' or '{'"),
                    sigil_offset,
                )?;
                Ok(Pattern::Var(name))
            }
            Some('{') => {
                // Object pattern: {key: $var, ...}
                self.reject_unless_jq_extensions("destructuring pattern")?;
                self.next();
                self.skip_ws();

                let mut entries = Vec::new();

                // `{}` is a syntax error in jq 1.7.1 (`unexpected '}'`, exit
                // 3): its grammar has no empty `ObjPats`. Accepting it used to
                // be harmless in value mode (no bindings, body runs), but in
                // path position a pattern with no step would seed the body at
                // the untouched register and `path(. as {} | .)` would answer
                // `[]` -- and `del(. as {} | .)` write -- where jq never
                // compiles (#2649 review).
                if self.peek() == Some('}') {
                    return Err(ParseError::new(
                        "expected a pattern entry ($var, key: pattern) in object pattern",
                        self.pos,
                    ));
                }

                'entries: loop {
                    self.skip_ws();
                    let entry_start = self.pos;
                    // `{$a}` shorthand: real jq desugars a bare `$var` entry
                    // to `a: $var` -- the variable's own name doubles as
                    // both the key to match and the binding pattern, with
                    // no `:` at all. Checked before the identifier/string-
                    // key branch below since `$` can't start either of
                    // those.
                    //
                    // `{$a: Pattern}` (#1204): the same key, but with an
                    // explicit `:` and its own pattern to further
                    // destructure the matched value -- `$a` still binds the
                    // whole value under its own name (same as the bare
                    // shorthand), *and* `Pattern` binds again, independently,
                    // against that same value. Real jq's `parser.y` compiles
                    // `'$' IDENT ':' Pattern` as a *single* production --
                    // `gen_object_matcher(gen_const(name), BLOCK(DUP, STOREV,
                    // Pattern))` -- i.e. one `INDEX name` step whose bytecode
                    // both stores the matched value into `$a` and recurses
                    // `Pattern` over it. That single-INDEX shape matters once
                    // path tracking is involved (#2649): a path-mode reader
                    // walks one `PatternEntry` as one tracked index step, so
                    // desugaring `{$a: Pattern}` into *two* same-key entries
                    // would wrongly perform a second tracked step against the
                    // parent value -- while an explicit `{a:$m, a:Pattern}`
                    // (two real entries, no `$`) must still perform two,
                    // matching jq's own refusal at the second step there.
                    // `PatternEntry.bind` carries the `$a` binding so a single
                    // entry can do both jobs. Peeking past the identifier for
                    // `:` is required to tell the two `$`-led shapes apart --
                    // shared with `parse_object_construction`'s own `{$a}`/
                    // `{$a: expr}` lookahead (#2724) via `parse_dollar_name`.
                    if self.peek() == Some('$') {
                        let sigil_offset = self.pos;
                        // #7716: `{$__loc__: $a}` is a syntax error jq recovers from at the `:`.
                        let named = self.parse_dollar_name().and_then(|named| {
                            self.reject_loc_as_binding_name(&named.0, None, sigil_offset)
                                .map(|()| named)
                        });
                        match named {
                            Err(error) => {
                                self.recover_object_entry(error, entry_start, false, true)?;
                            }
                            Ok((name, _line, has_colon)) => {
                                if has_colon {
                                    self.next();
                                    self.skip_ws();
                                    let nested = self.parse_pattern()?;
                                    entries.push(PatternEntry {
                                        key: ObjectKey::Literal(name.clone()),
                                        bind: Some(name),
                                        pattern: nested,
                                    });
                                } else {
                                    entries.push(PatternEntry {
                                        key: ObjectKey::Literal(name.clone()),
                                        bind: None,
                                        pattern: Pattern::Var(name),
                                    });
                                }
                            }
                        }
                    } else {
                        // #7716: a syntax error in the key is one jq's parser recovers from at
                        // this pattern ([`Self::recover_object_entry`]).
                        let keyed: Result<ObjectKey, ParseError> = 'key: {
                            // Parse key: `(expr)` (#2677, a computed key -- the
                            // same production object construction's own
                            // `(expr):` branch uses, just above in this file),
                            // a plain or interpolated string (`"..."`/`"\(...)"`
                            // -- an interpolation is itself a computed key, so
                            // it shares the `Expr` arm), or a bare identifier.
                            let key = if self.peek() == Some('(') {
                                let key_start = self.pos;
                                self.next();
                                let key_expr = entry_try!('key, self.parse_expr());
                                entry_try!('key, self.expect(')'));
                                self.count_pattern_computed_key()?;
                                // #3018: a *constant* non-string key is refused at
                                // compile time (`Cannot use number (1) as object
                                // key`), exactly where jq's `check_object_key`
                                // refuses it; only computed and string keys reach
                                // evaluation. The object-*construction* sibling
                                // `{(1): 1}` takes the same gate in jq mode only
                                // (#5501, `parse_object_construction`): yq
                                // stringifies a number key, so yq mode keeps its
                                // runtime verdict.
                                let refused = match self.mode {
                                    ParserMode::Jq => Self::constant_key_error::<JqSemantics>(
                                        &key_expr, key_start,
                                    ),
                                    ParserMode::Yq => Self::constant_key_error::<YqSemantics>(
                                        &key_expr, key_start,
                                    ),
                                };
                                if let Some(error) = refused {
                                    // jq records it and parses on (#5510); yq's own parser stops.
                                    if self.mode == ParserMode::Jq {
                                        self.deferred_key_errors
                                            .entry(error.position)
                                            .or_insert(error);
                                    } else {
                                        return Err(error);
                                    }
                                }
                                ObjectKey::Expr(Box::new(key_expr))
                            } else if let Some(key) =
                                entry_try!('key, self.parse_pattern_string_key())
                            {
                                key
                            } else {
                                ObjectKey::Literal(entry_try!('key, self.parse_qualified_ident()))
                            };

                            self.skip_ws();
                            entry_try!('key, self.expect(':'));
                            Ok(key)
                        };
                        let failed = match keyed {
                            Ok(key) => {
                                self.skip_yq_space();
                                self.skip_ws();

                                // Parse the pattern for this key
                                match self.parse_pattern() {
                                    Ok(pattern) => {
                                        entries.push(PatternEntry {
                                            key,
                                            bind: None,
                                            pattern,
                                        });
                                        None
                                    }
                                    Err(error) if self.mode == ParserMode::Jq => Some(error),
                                    Err(error) => return Err(error),
                                }
                            }
                            Err(error) => Some(error),
                        };
                        if let Some(error) = failed {
                            if !self.recovers_at_entry(entry_start, error.position, true) {
                                return Err(error);
                            }
                            self.recover_object_entry(error, entry_start, false, true)?;
                        }
                    }

                    loop {
                        self.skip_ws();
                        match self.peek() {
                            Some(',') => {
                                self.next();
                                continue 'entries;
                            }
                            Some('}') => {
                                self.next();
                                break 'entries;
                            }
                            _ => {
                                let error =
                                    ParseError::new("expected ',' or '}' in pattern", self.pos);
                                self.recover_object_entry(error, entry_start, false, true)?;
                            }
                        }
                    }
                }

                Ok(Pattern::Object(entries))
            }
            Some('[') => {
                // Array pattern: [$first, $second, ...]
                self.reject_unless_jq_extensions("destructuring pattern")?;
                self.next();
                self.skip_ws();

                let mut patterns = Vec::new();

                // `[]` is a syntax error in jq 1.7.1 too (`unexpected ']'`);
                // see the object case above.
                if self.peek() == Some(']') {
                    return Err(ParseError::new(
                        "expected a pattern ($var, {key: $var}, or [$var]) in array pattern",
                        self.pos,
                    ));
                }

                loop {
                    self.skip_ws();
                    let pattern = self.parse_pattern()?;
                    patterns.push(pattern);

                    self.skip_ws();
                    match self.peek() {
                        Some(',') => {
                            self.next();
                            continue;
                        }
                        Some(']') => {
                            self.next();
                            break;
                        }
                        _ => {
                            return Err(ParseError::new(
                                "expected ',' or ']' in pattern",
                                self.pos,
                            ));
                        }
                    }
                }

                Ok(Pattern::Array(patterns))
            }
            _ => Err(ParseError::new(
                "expected pattern ($var, {key: $var}, or [$var])",
                self.pos,
            )),
        }
    }

    /// Parse a label expression.
    /// Syntax: label $name | expr
    fn parse_label_expr(&mut self) -> Result<Expr, ParseError> {
        self.consume_keyword("label");
        self.skip_ws();

        // Expect $name
        if self.peek() != Some('$') {
            return Err(ParseError::new("expected '$' after 'label'", self.pos));
        }
        let sigil_offset = self.pos;
        self.next();
        let name = self.parse_variable_name()?;
        // #7458: `label $__loc__` is a syntax error, as the other binding sites are (#3029).
        self.reject_loc_as_binding_name(&name, Some("BINDING"), sigil_offset)?;
        self.skip_ws();

        // Expect '|'
        if self.peek() != Some('|') {
            return Err(ParseError::new("expected '|' after label name", self.pos));
        }
        self.next();
        self.skip_ws();

        // Parse body expression
        let body = self.parse_expr()?;

        Ok(Expr::Label {
            name,
            body: Box::new(body),
        })
    }

    /// Parse a break expression.
    /// Syntax: break $name
    /// #2687: real jq does not treat `break` as a primitive -- its parser
    /// desugars `break $x` into a *named call* to `error/0` (`gen_call("error",
    /// gen_noop())` in `parser.y`), resolved through ordinary lexical scope
    /// exactly like any other call. That means a `def error:` in scope at the
    /// break's own position intercepts it: the label stops catching it, the
    /// def's value becomes an ordinary extra output, and evaluation continues
    /// past the break instead of unwinding. succinctly's own `Expr::Break` is
    /// evaluated directly with no name lookup, so a shadowing `def error:` had
    /// no effect on it -- a silently wrong *number* of outputs, not just a
    /// wrong value, per ADR-0018 (real jq's own inconsistency, reproduced
    /// bug-for-bug).
    ///
    /// Mirrors `parse_shadowable_special_form`'s wrap step directly rather
    /// than going through it: that helper's failure path
    /// (`retry_shadow_candidate_as_generic_call`) re-parses the fallback as an
    /// ordinary call *named after the keyword itself* (`break(...)`), which is
    /// not the shape being desugared to here -- `break $x` never fails to
    /// parse once the `$name` is read, so there is no failure path to share.
    /// `shadowable_defs.contains("error")` is the same fast-reject the other
    /// special forms use: on a program with no `def error` anywhere, this
    /// parses to the exact `Expr::Break` node it always has, byte-identical
    /// AST, zero evaluator cost.
    ///
    /// Deliberately does not carry jq's own `{"__jq":N}` sentinel value as the
    /// wrapped call's (nonexistent) input -- a genuinely shadowing `def
    /// error: .;` observes the ambient `.` here instead of that sentinel.
    /// Recorded as a divergence in `docs/compliance/jq/limitations.md` rather
    /// than chased: carrying it would mean *not* falling back to a bare
    /// `Expr::Break` when nothing shadows it (the overwhelmingly common case),
    /// widening the shape every break-aware evaluator arm
    /// (`needs_path_context`, `owned_identity_step`, `path_context_step_generic`,
    /// ...) has to recognize for no observable benefit outside that one
    /// `def error: .;` construction.
    ///
    /// `break $name` is a `Term` in jq's grammar, so a postfix applies to it (#7557): `break
    /// $f.a`, `break $f[0]` and `break $f.[]` parse, and the postfix never runs. Out of line, so
    /// the recursive term parser that calls it holds none of this frame (#7069).
    #[inline(never)]
    fn parse_break_expr(&mut self) -> Result<Expr, ParseError> {
        let keyword_offset = self.pos;
        self.consume_keyword("break");
        self.skip_ws();

        // Expect $name
        if self.peek() != Some('$') {
            return Err(ParseError::new("expected '$' after 'break'", self.pos));
        }
        let sigil_offset = self.pos;
        self.next();
        let name = self.parse_variable_name()?;
        // #7458: `break $__loc__` is a syntax error, as is `label $__loc__`.
        self.reject_loc_as_binding_name(&name, Some("BINDING"), sigil_offset)?;

        // #2964: record the site unconditionally -- before the
        // `wrap_shadowable_call` wrapper below decides whether this `break`
        // stays a bare `Expr::Break` or becomes `error(Expr::Break)` under a
        // shadowing `def error:`. The compile-time label-scope check runs in
        // `resolve::check` on *both* shapes (the bare leaf arm and, when the
        // wrapper's `FuncCall` resolves, a pre-check), so the position table
        // must hold every textual `break`, whatever its final form.
        self.break_sites.push(BreakSite {
            name: name.clone(),
            offset: keyword_offset,
        });

        let node = Expr::Break(name);
        let term = if self.shadowable_defs.contains("error") {
            Self::wrap_shadowable_call("error", node)
        } else {
            node
        };
        self.parse_postfix(term)
    }

    /// Parse a `def`'s optional `(PARAMS)` parameter list, one [`Param`]
    /// per entry recording whether it was written `$`-style or bare --
    /// #2283: the two shapes bind a call-site argument identically, but
    /// answer a different outer-`$var`-shadowing question once a nested
    /// `def` is involved (see `Param`'s own doc comment, `src/jq/expr.rs`).
    /// One definition shared by `parse_def_expr`/`parse_func_def_parts`
    /// instead of two independent copies of this loop, per this
    /// codebase's own "duplicated predicates diverge silently" lesson
    /// (#106) -- a first version of this exact fix had two copies and
    /// nothing would have caught them drifting apart.
    fn parse_func_params(&mut self) -> Result<Vec<Param>, ParseError> {
        if self.peek() != Some('(') {
            return Ok(Vec::new());
        }
        self.next();
        self.skip_ws();
        let mut params = Vec::new();

        // jq's grammar has no empty parameter list: `def f(): 1;` is a syntax error (#5454).
        if self.mode == ParserMode::Jq && self.peek() == Some(')') {
            return Err(ParseError::new("syntax error, unexpected ')'", self.pos));
        }
        if self.peek() != Some(')') {
            loop {
                // Parameters can be $var or just var
                let is_dollar = self.peek() == Some('$');
                let sigil_offset = self.pos;
                if is_dollar {
                    self.next();
                }
                let name = if is_dollar {
                    self.parse_variable_name()?
                } else {
                    self.parse_qualified_ident()?
                };
                if is_dollar {
                    self.reject_loc_as_binding_name(&name, Some("IDENT or BINDING"), sigil_offset)?;
                } else {
                    self.reject_reserved_word_as_name(&name, "IDENT or BINDING", sigil_offset)?;
                }
                params.push(if is_dollar {
                    Param::Dollar(name)
                } else {
                    Param::Bare(name)
                });
                self.skip_ws();

                // #7457: parameters are separated by `;` only; jq's grammar has no `,` there
                // (`def f(a,b): a; f(5;6)` is `unexpected ','`), and yq has no `def` to follow.
                match self.peek() {
                    Some(';') => {
                        self.next();
                        self.skip_ws();
                    }
                    Some(')') => break,
                    _ => {
                        return Err(ParseError::new(
                            "expected ';' or ')' in parameter list",
                            self.pos,
                        ));
                    }
                }
            }
        }
        self.expect(')')?;
        Ok(params)
    }

    /// Parse a function definition.
    /// Syntax: def NAME: BODY; or def NAME(PARAMS): BODY;
    fn parse_def_expr(&mut self) -> Result<Expr, ParseError> {
        self.consume_keyword("def");
        self.skip_ws();

        // Parse function name
        let name = self.parse_def_name()?;
        self.skip_ws();

        // Parse optional parameters
        let params = self.parse_func_params()?;

        self.skip_ws();
        self.expect(':')?;
        self.skip_ws();

        // Parse function body
        let body = self.parse_expr()?;
        self.skip_ws();

        // Expect semicolon
        self.expect(';')?;
        self.forget_yq_semicolon();
        self.skip_ws();

        // Parse the rest of the expression where this function is in scope
        let then = self.parse_expr()?;

        Ok(Expr::FuncDef {
            name,
            params,
            body: Box::new(body),
            then: Box::new(then),
            bound: FuncDefBound::default(),
        })
    }

    /// Parse a function call or return an error for unknown identifier.
    /// Function call syntax: NAME or NAME(args; args; ...) or NAMESPACE::NAME(args)
    fn parse_func_call_or_error(&mut self) -> Result<Expr, ParseError> {
        let start_pos = self.pos;
        let name = self.parse_ident()?;

        // Check for namespaced call (module::func). Both oracles require `::`
        // to be strictly adjacent to the namespace identifier and the function
        // name (`mymod::func`); whitespace around the token is a syntax error
        // (`unexpected ':'` in jq, `lexer: invalid input text` in yq), never a
        // namespaced call. So the check happens before `skip_ws()` (#3116).
        if self.peek_str(2) == "::" {
            return self.parse_namespaced_call(start_pos, name);
        }
        self.skip_ws();

        // Check for function arguments. Whitespace before `(` is allowed by
        // both oracles (`map (.*2)`, `f (1)` are calls), unlike `::` above.
        let args = if self.peek() == Some('(') {
            self.next();
            self.skip_ws();
            let mut args = Vec::new();

            // jq's grammar has no empty argument list: `f()` is a syntax error (#5454).
            if self.mode == ParserMode::Jq && self.peek() == Some(')') {
                return Err(ParseError::new("syntax error, unexpected ')'", self.pos));
            }
            if self.peek() != Some(')') {
                loop {
                    // Each `;`-separated slot is a full expression — comma
                    // included (#155) — matching jq's `Arg: Exp` grammar.
                    let arg = self.parse_expr()?;
                    args.push(arg);
                    self.skip_ws();

                    match self.peek() {
                        Some(';') => {
                            self.next();
                            self.skip_ws();
                        }
                        Some(')') => break,
                        _ => {
                            return Err(ParseError::new(
                                "expected ';' or ')' in function arguments",
                                self.pos,
                            ));
                        }
                    }
                }
            }
            self.expect(')')?;
            args
        } else {
            Vec::new()
        };

        // Return as function call - the evaluator will check if it's defined
        // Note: for known identifiers that aren't functions, we'd have returned earlier
        // So if we reach here, it's either a user-defined function call or an error
        //
        // #2085: record where this call's identifier actually started, so an
        // unresolved-call diagnostic can cite the call rather than text-search
        // for the name and find an unrelated same-spelling occurrence.
        // #6684: jq's `_nwise` is defined in its builtin.jq. A `def _nwise` of the program's (or of
        // an included module's, `extra`) keeps the name, as any builtin is shadowed.
        if self.mode == ParserMode::Jq && name == "_nwise" && matches!(args.len(), 1 | 2) {
            // A program that spells `def _nwise` anywhere keeps the expansion as a
            // `builtin_fallback`, which `resolve.rs` takes only where no `def _nwise` of this
            // arity is in scope (#2036).
            let shadowable = self.shadowable_defs.contains("_nwise");
            let expanded = nwise_expansion(args);
            return Ok(if shadowable {
                Self::wrap_shadowable_call("_nwise", expanded)
            } else {
                expanded
            });
        }

        self.record_call_site(name.clone(), args.len(), start_pos);
        Ok(Expr::FuncCall {
            name,
            args,
            builtin_fallback: None,
        })
    }

    /// Record one call's identifier position for an unresolved-call
    /// diagnostic (#2085) to cite later, rather than falling back to a text
    /// search that could match an unrelated same-spelling occurrence. `name`
    /// is the diagnostic's own spelling -- a plain call's bare name, or
    /// (#3010) a namespaced call's joined `namespace::name` form, matching
    /// `rewrite_namespaced_calls`'s (`jq_runner/module_loader.rs`) join for the same call.
    fn record_call_site(&mut self, name: String, arity: usize, offset: usize) {
        self.call_sites.push(CallSite {
            name,
            arity,
            offset,
        });
    }

    /// The `Expr`-returning counterpart of
    /// [`Self::zero_arity_or_wrong_arity_call`]'s "detected wrong arity,
    /// rewind and delegate" shape -- also still how
    /// [`Self::parse_required_single_arg`]'s *first* checkpoint (no `(` at
    /// all) resolves a wrong-arity call; its *second* checkpoint no longer
    /// rewinds at all as of #2749, see [`Self::wrong_arity_call`] -- for the
    /// dedicated-parse-function family
    /// (`parse_range_expr`, `parse_first_expr`, `parse_limit_expr`, ...)
    /// that returns `Expr` directly rather than going through
    /// [`Self::try_parse_builtin`]'s `Option<Builtin>` fallback protocol
    /// (#2237). `start_pos` must be the position *before* the keyword was
    /// consumed. Call only in jq mode -- a non-jq-mode call site keeps
    /// raising its own original raw `ParseError` unchanged, matching every
    /// other rewind site's identical carve-out (real yq has no name/arity
    /// resolution vocabulary at all, so jq's own "X/N is not defined"
    /// wording would be a new divergence there, not a fix).
    ///
    /// Applies [`Self::parse_postfix`] to the resolved call before
    /// returning it (review finding): `parse_func_call_or_error` alone
    /// leaves a trailing `.field`/`[idx]` as a raw "unexpected character"
    /// parse error, exactly the `null(1).foo` regression
    /// [`Self::zero_arity_or_wrong_arity_call`]'s own doc comment already
    /// recounts -- confirmed live against jq 1.7.1: `range(1;2;3;4).foo`
    /// reports `range/4 is not defined`, not a syntax error.
    fn rewind_to_wrong_arity_call(&mut self, start_pos: usize) -> Result<Expr, ParseError> {
        self.pos = start_pos;
        let call = self.parse_func_call_or_error()?;
        self.parse_postfix(call)
    }

    /// [`Self::rewind_to_wrong_arity_call`] for a site that has **already
    /// parsed** one or more argument expressions -- resolves the same
    /// wrong-arity call without re-parsing them (#2686).
    ///
    /// The rewinding form re-parses the call's whole argument text from
    /// `start_pos`. For a *nested* wrong-arity call that is
    /// `O(2^depth)`: every level parses its argument subtree once on the
    /// way in and once again on the rewind, and the rewind's own
    /// `parse_expr` descends into the next level down, which does the same.
    /// Measured before this existed, `until(` * 24 + `1;2;3` + `)` * 24 took
    /// 18 s to *parse* where jq 1.7.1 rejects the same text in 20 ms, growing
    /// ~1.9x per level. This is the same denial-of-service shape #2036 closed
    /// twice (`wrap_shadowable_call`'s arg cloning, and
    /// `retry_shadow_candidate_as_generic_call`'s `SHADOW_RETRY_BUDGET`); a
    /// budget would only cap it, so this removes the exponent instead.
    ///
    /// The already-parsed `args` are exactly what a rewind would have
    /// re-derived, so this picks up where the caller stopped: it continues
    /// [`Self::parse_func_call_or_error`]'s own `;`-separated loop from the
    /// current position, closes on `)`, and assembles the identical
    /// `Expr::FuncCall` -- same name, same argument order, same `CallSite`
    /// offset for #2085's diagnostics, and the same [`Self::parse_postfix`]
    /// tail its rewinding sibling applies (`range(1;2;3;4).foo` must report
    /// `range/4 is not defined`, not a syntax error).
    ///
    /// `start_pos` is read only to recover the call's *name*, which the
    /// caller consumed as a keyword before it knew the arity was wrong; the
    /// cursor is restored immediately, so no argument text is re-scanned.
    ///
    /// Call only in jq mode, same carve-out as the rewinding form.
    fn wrong_arity_call_from_parsed(
        &mut self,
        start_pos: usize,
        mut args: Vec<Expr>,
    ) -> Result<Expr, ParseError> {
        let resume = self.pos;
        self.pos = start_pos;
        let name = self.parse_ident()?;
        self.pos = resume;

        // `parse_func_call_or_error`'s own argument loop, entered mid-list.
        // Every caller has just run `skip_ws`, which is where that loop
        // expects to be when it inspects the separator.
        loop {
            match self.peek() {
                Some(';') => {
                    self.next();
                    self.skip_ws();
                    args.push(self.parse_expr()?);
                    self.skip_ws();
                }
                Some(')') => break,
                _ => {
                    return Err(ParseError::new(
                        "expected ';' or ')' in function arguments",
                        self.pos,
                    ));
                }
            }
        }
        self.expect(')')?;

        self.record_call_site(name.clone(), args.len(), start_pos);
        let call = Expr::FuncCall {
            name,
            args,
            builtin_fallback: None,
        };
        self.parse_postfix(call)
    }

    /// [`Self::expect_or_wrong_arity`] for the sites that hold already-parsed
    /// arguments (#2686), routing to
    /// [`Self::wrong_arity_call_from_parsed`] instead of a rewind.
    ///
    /// Shaped as "check, else return" rather than its sibling's
    /// `Result<(), Result<..>>` so `args` is moved only on the failing
    /// branch, which diverges -- the caller keeps using its own `cond`/
    /// `update` bindings afterwards on the success path.
    ///
    /// Non-jq mode raises `expect`'s own natural error, identical to the
    /// rewinding sibling's carve-out.
    fn wrong_arity_or_expect(
        &mut self,
        start_pos: usize,
        expected: char,
        args: Vec<Expr>,
    ) -> Result<Expr, ParseError> {
        if self.mode == ParserMode::Jq {
            return self.wrong_arity_call_from_parsed(start_pos, args);
        }
        // `expect` is guaranteed to fail: every caller passes a character
        // that is not next -- most check `peek() != Some(expected)` first,
        // and `parse_join_expr` chooses it from the arms its `match` on
        // `peek()` has already ruled out (#9049). Mapped rather than
        // followed by an `unreachable!` statement so the never-taken arm is
        // part of this one expression, exactly as `expect_or_wrong_arity`
        // writes the identical carve-out just below.
        self.expect(expected).map(|()| unreachable!())
    }

    /// [`Self::wrong_arity_or_expect`] for a checkpoint whose caller's own
    /// return type has no slot for an already-resolved `Expr` -- originally
    /// every [`Self::try_parse_builtin`] arm answering a `Builtin` (#2807),
    /// now also [`Self::parse_required_single_arg`] answering an `Expr`
    /// directly (#2749). Generic over that answer type `T` purely so both
    /// callers can return their own `Ok(None)`; the body never touches `T`
    /// itself -- every real value travels through [`Self::wrong_arity_call`]
    /// instead, exactly as it always did.
    ///
    /// #2807's original motivation: the 27 multi-argument and
    /// optional-arity arms in `try_parse_builtin` checked their argument
    /// boundaries with a bare `self.expect(';')?` / `self.expect(')')?`, so
    /// a wrong-arity call under a shadowing `def` reached
    /// `parse_primary_inner`'s `Err` arm and was recovered only by
    /// [`Self::retry_shadow_candidate_as_generic_call`]'s re-parse -- which
    /// re-scans the whole argument text from the keyword (`O(2^depth)` when
    /// nested, #2686's shape) and spends one unit of the process-wide
    /// [`SHADOW_RETRY_BUDGET`]. 65 flat `def test(a;b;c): a; test(1;2;3)`
    /// calls, or 7 nested ones, exhausted that budget and turned a program
    /// jq 1.7.1 accepts into a raw `expected ')', found ';'` parse error.
    /// Handing the already-parsed arguments over instead reaches the same
    /// generic call with no re-parse and no budget draw -- and, for an
    /// *unshadowed* spelling, replaces that parse error with jq's own
    /// `test/3 is not defined` (#2573's MULTI-ARG remainder).
    ///
    /// #2749 reuses the identical mechanism for
    /// [`Self::parse_required_single_arg`]'s own trailing-`)` checkpoint,
    /// which had the same `O(2^depth)` shape via a plain rewind-and-reparse
    /// (`has(1;2)` nested to depth *d* cost `2^d` re-parses of the same
    /// text) -- that site answers an `Expr` rather than a `Builtin`, which
    /// is why this helper is generic rather than staying `Builtin`-only.
    ///
    /// The parked value is collected by `parse_primary_inner`; see
    /// [`Self::wrong_arity_call`] for why it travels in a field. Shaped as
    /// "check, else return" like its sibling, so `args` moves only on the
    /// diverging branch and the caller keeps using its own bindings on the
    /// success path. yq mode raises `expect`'s own natural error, the same
    /// carve-out every member of this family applies.
    fn builtin_wrong_arity_or_expect<T>(
        &mut self,
        start_pos: usize,
        expected: char,
        args: Vec<Expr>,
    ) -> Result<Option<T>, ParseError> {
        let call = self.wrong_arity_or_expect(start_pos, expected, args)?;
        debug_assert!(
            self.wrong_arity_call.is_none(),
            "a parked wrong-arity call was not collected by parse_primary_inner (#2807)"
        );
        self.wrong_arity_call = Some(call);
        Ok(None)
    }

    /// One shared definition of the 7-line argument-boundary checkpoint
    /// hand-copied at ~15 sites (#2391) across the eight dedicated
    /// special-form parsers that resolve a mismatch via
    /// [`Self::rewind_to_wrong_arity_call`] (`parse_limit_expr`/
    /// `parse_until_expr`/`parse_while_expr`/`parse_repeat_expr`/
    /// `parse_first_expr`/`parse_last_expr`/`parse_range_expr`/
    /// `parse_error_expr`): `if self.peek() != Some(expected) { if jq mode,
    /// rewind and resolve as a (possibly shadowed) wrong-arity call;
    /// otherwise raise `expect`'s own natural error }`.
    ///
    /// Returns `Ok(())` when the check passes -- the caller still owns its
    /// own `self.next()` to actually consume `expected`, unchanged from
    /// every site's original shape -- or `Err(result)` carrying exactly
    /// what the caller should immediately `return`: `if let Err(early) =
    /// self.expect_or_wrong_arity(expected, start_pos) { return early; }`.
    fn expect_or_wrong_arity(
        &mut self,
        expected: char,
        start_pos: usize,
    ) -> Result<(), Result<Expr, ParseError>> {
        if self.peek() == Some(expected) {
            return Ok(());
        }
        if self.mode == ParserMode::Jq {
            return Err(self.rewind_to_wrong_arity_call(start_pos));
        }
        Err(self.expect(expected).map(|()| unreachable!()))
    }

    /// [`Self::expect_or_wrong_arity`]'s sibling for the
    /// `Result<Option<T>, ParseError>`-returning family instead
    /// (`Self::parse_required_single_arg`, `env`'s own `env(VAR)` parsing,
    /// #2391): a mismatch rewinds to `start_pos` and signals "not a match"
    /// (`Ok(None)`) in jq mode, letting the caller's own shadow-candidate
    /// fallback resolve it, rather than resolving the wrong-arity call
    /// itself the way `expect_or_wrong_arity` does. yq mode raises
    /// `expect`'s own natural error, same as its sibling.
    fn expect_or_none<T>(
        &mut self,
        expected: char,
        start_pos: usize,
    ) -> Result<(), Result<Option<T>, ParseError>> {
        if self.peek() == Some(expected) {
            return Ok(());
        }
        if self.mode == ParserMode::Jq {
            self.pos = start_pos;
            return Err(Ok(None));
        }
        Err(self.expect(expected).map(|()| unreachable!()))
    }

    /// Parse a format string: @text, @json, @uri, @dsv(delimiter), etc.
    fn parse_format_string(&mut self) -> Result<Expr, ParseError> {
        self.expect('@')?;

        // Parse the format name. #3357 review: widened from
        // `is_ascii_alphabetic() || c == '6' || c == '4'` (a special case
        // for base64/base64d's own digits) to alphanumeric-or-underscore --
        // confirmed live against jq 1.7.1 that its own format token has no
        // narrower grammar than this: `@1foo`, `@foo_bar` and `@_foo` all
        // defer to the same runtime "X is not a valid format" jq's other
        // unknown names do, not a compile error, and no leading-character
        // restriction (unlike a general identifier) applies.
        let format_start = self.pos;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            self.next();
        }

        let format_name = &self.input[format_start..self.pos];
        // yq's lexer has no `@text` or `@html` token (#5444); every other format named below is
        // yq's, `@dsv` is wholly new syntax, and an unknown name is rejected in yq mode already.
        if matches!(format_name, "text" | "html") {
            self.reject_unless_jq_extensions_at(&format!("@{format_name}"), format_start - 1)?;
        }
        // yq's other `@` names are its codec operators rather than string formats (#9063):
        // `@xml` is `to_xml(0)`, and `@NAMEd` is `from_NAME`.
        if self.mode == ParserMode::Yq {
            let operator = match format_name {
                "xml" => Some(Builtin::TextCodec(TextCodec::ToXml(0))),
                "xmld" => Some(Builtin::TextCodec(TextCodec::FromXml)),
                "propsd" => Some(Builtin::TextCodec(TextCodec::FromProps)),
                "csvd" => Some(Builtin::TextCodec(TextCodec::FromCsv)),
                "tsvd" => Some(Builtin::TextCodec(TextCodec::FromTsv)),
                "yamld" | "jsond" => Some(Builtin::FromYaml),
                _ => None,
            };
            if let Some(operator) = operator {
                return Ok(Expr::Builtin(operator));
            }
        }
        let format_type = match format_name {
            "text" => FormatType::Text,
            "json" => FormatType::Json,
            "uri" => FormatType::Uri,
            "csv" => FormatType::Csv,
            "tsv" => FormatType::Tsv,
            "dsv" => {
                // @dsv(delimiter) - parse the delimiter argument
                self.skip_ws();
                self.expect('(')?;
                self.skip_ws();

                // Parse delimiter as a string literal
                if self.peek() != Some('"') {
                    return Err(ParseError::new(
                        "expected string delimiter argument for @dsv".to_string(),
                        self.pos,
                    ));
                }

                let delimiter = self.parse_string_literal()?;

                self.skip_ws();
                self.expect(')')?;
                FormatType::Dsv(delimiter)
            }
            "base64" => FormatType::Base64,
            "base64d" => FormatType::Base64d,
            "html" => FormatType::Html,
            "sh" => FormatType::Sh,
            "urid" => FormatType::Urid,
            "yaml" => FormatType::Yaml,
            "props" => FormatType::Props,
            // #3357: jq mode only, and only when a name actually followed
            // the `@`. jq's own grammar accepts any `@name` token at parse
            // time and defers the "is this a real format" check to when
            // the format is actually applied -- confirmed live against jq
            // 1.7.1 (`@foo "x"` compiles; `1 | @foo` raises `foo is not a
            // valid format` at runtime). A bare `@` with nothing after it
            // is a different case: jq's own lexer rejects it as
            // `unexpected INVALID_CHARACTER` at compile time (exit 3, not
            // 5) -- confirmed live -- since there's no token there at all,
            // not an unrecognized one, so this stays the pre-#3357 parse
            // error for that case specifically. yq's lexer rejects an
            // unrecognized `@name` outright regardless of length, so this
            // stays a parse error there too, unchanged.
            _ if self.mode == ParserMode::Jq && !format_name.is_empty() => {
                FormatType::Unknown(format_name.to_string())
            }
            _ => {
                return Err(ParseError::new(
                    format!("unknown format '@{format_name}'"),
                    format_start,
                ));
            }
        };

        Ok(Expr::Format(format_type))
    }

    /// A zero-arity keyword (`null`/`true`/`false`/`not`, or anything
    /// [`try_parse_builtin`] recognizes) immediately followed by `(<args>)`
    /// (at least one argument), **in jq mode**, is a wrong-arity call, not a
    /// stray token -- real jq resolves it at compile time via name/arity
    /// resolution ("`length/1 is not defined`", the same class #1473/#2037
    /// already give a genuinely-undefined name), not as a raw parser
    /// rejection of the `(` (#2110). Whitespace before `(` is allowed too,
    /// matching real jq (`length (1)` errors identically to `length(1)`).
    ///
    /// yq mode never rewinds, regardless of argument count: real yq (v4.53.3)
    /// has no name/arity resolution vocabulary at all -- confirmed live,
    /// `null(1)` and `length(1)` both give the identical generic "bad
    /// expression, please check expression syntax" -- so jq's "X/N is not
    /// defined" wording would be a *new*, jq-flavored divergence in yq mode,
    /// not a fix. yq mode keeps the pre-#2110 generic parse-error rejection
    /// unchanged.
    ///
    /// An *empty* `()` is deliberately excluded from the rewind: real jq's
    /// grammar has no zero-argument parenthesized call shape at all, for
    /// any name -- confirmed live, `def f: 1; f()` is a syntax error
    /// ("unexpected ')'") in real jq exactly like `length()`/
    /// `undefinedname()` are, not a name/arity resolution error. Rewinding
    /// `length()` the same way as `length(1)` would ask
    /// [`Self::parse_func_call_or_error`] to answer a question it isn't --
    /// that function's own empty-arg-list leniency (`FuncCall { args: [] }`)
    /// exists for the ordinary "just call `foo`" case, not this one, and for
    /// any name [`resolve.rs`]'s builtin roster tracks at arity 0 for an
    /// unrelated reason (a real jq builtin succinctly doesn't implement,
    /// e.g. `cbrt`) it would let compile-time resolution wrongly accept the
    /// call, deferring the failure to a confusing runtime "undefined
    /// function" error instead. Leaving `()` alone here restores exactly
    /// the pre-#2110 behavior (a raw parser rejection of the stray `(`) --
    /// not a match for jq's own wording, but not a new divergence either,
    /// and never worse than what `main` already did.
    ///
    /// `start_pos` must be the position *before* the keyword was consumed:
    /// on a hit, this rewinds there and re-parses the same text through
    /// [`Self::parse_func_call_or_error`], which treats it as an ordinary
    /// (name, args) call for the resolver to reject by arity -- exactly as
    /// if the keyword recognizer had never matched at all. `if`-style syntax
    /// keywords are not `Expr::FuncCall`-shaped in real jq either (`if(1)`
    /// is a genuine syntax error there, not `if/1 is not defined`), so only
    /// call this from a site that already recognized a true zero-arity
    /// *builtin* or literal (`null`/`true`/`false`/`not`, or anything
    /// [`try_parse_builtin`] recognizes) -- never from `if`/`try`/`reduce`/
    /// `def`/etc.
    ///
    /// Postfix (`.field`, `[idx]`) is applied uniformly to whichever `Expr`
    /// this returns, matching the sibling call site inside
    /// [`Self::parse_primary_inner`] that already needed it for a bare
    /// builtin (`env.PATH`) -- earlier revisions of this fix only wrapped
    /// that one site, which left a wrong-arity `null`/`true`/`false`/`not`
    /// call followed by postfix syntax (`null(1).foo`) with the *same* raw
    /// parser rejection this whole function exists to replace, and, worse,
    /// broke postfix chaining after a legitimately name/arity-*resolved*
    /// call too (`def null(x): {foo:x}; null(1).foo` must parse -- real jq
    /// accepts it and returns `1` -- not just fail cleanly).
    ///
    /// [`try_parse_builtin`]: Self::try_parse_builtin
    /// [`resolve.rs`]: super::resolve
    ///
    /// `shadow_name` (#2036): `Some(name)` for a keyword that real jq lets a
    /// `def` shadow (`not`, and everything [`try_parse_builtin`] recognizes);
    /// `None` for one it never can (`null`/`true`/`false` are literal tokens
    /// in jq's own grammar, not identifier-based calls -- confirmed live,
    /// `def null: 1; null` stays `null` in both jq 1.7.1 and here). Only
    /// consulted in the tail (bare-keyword) branch below, never the
    /// wrong-arity rewind above: that branch already unconditionally
    /// reparses as a generic call with no fallback attached, which is
    /// already exactly correct here too (`not(x)` where `not/1` is not in
    /// scope has no zero-arity fallback to offer regardless of shadowing --
    /// `Expr::Not` only ever represents the arity-0 case). The tail's own
    /// reparse, by contrast, can only ever yield zero args (having reached
    /// the tail at all means there was no unconsumed non-empty arg list
    /// following), so its result's arity always matches `parsed`'s.
    fn zero_arity_or_wrong_arity_call(
        &mut self,
        start_pos: usize,
        shadow_name: Option<&str>,
        parsed: Expr,
    ) -> Result<Expr, ParseError> {
        let after_keyword = self.pos;
        self.skip_ws();
        if self.peek() == Some('(') {
            let paren_pos = self.pos;
            self.next();
            self.skip_ws();
            let has_arg = self.peek() != Some(')');
            self.pos = paren_pos;
            // yq mode: real yq has no name/arity resolution vocabulary at
            // all -- confirmed live (yq v4.53.3), `null(1)` and `length(1)`
            // both give the identical generic "bad expression, please
            // check expression syntax" regardless of name or arity. Real
            // jq's own "X/N is not defined" wording this rewind produces
            // would be a *new*, jq-flavored divergence in yq mode, not a
            // fix -- so only jq mode rewinds; yq mode falls through to the
            // pre-#2110 generic parse-error rejection below, unchanged.
            if has_arg && self.mode == ParserMode::Jq {
                self.pos = start_pos;
                let call = self.parse_func_call_or_error()?;
                return self.parse_postfix(call);
            }
        }
        self.pos = after_keyword;
        if let Some(name) = shadow_name {
            if self.shadowable_defs.contains(name) {
                let wrapped = Self::wrap_shadowable_call(name, parsed);
                return self.parse_postfix(wrapped);
            }
        }
        self.parse_postfix(parsed)
    }

    /// The single-required-argument counterpart of
    /// [`Self::zero_arity_or_wrong_arity_call`] (#2237): a builtin like
    /// `has(expr)`/`select(expr)` that always requires exactly one
    /// parenthesized argument currently parses that argument inline (`expect
    /// ('(')` / `parse_expr` / `expect(')')`, each propagated via `?`), so a
    /// wrong-arity call -- no `(` at all (`has`), or more than one
    /// `;`-separated argument (`has(1;2)`) -- raises the raw structural
    /// ParseError immediately, never reaching #1473/#2037's name/arity
    /// resolver the way #2110 already routes a *zero*-arity builtin's own
    /// wrong-arity call.
    ///
    /// On the correct shape, returns `Ok(Some(expr))`. On a wrong-arity
    /// shape at the **first** checkpoint (no `(` at all, e.g. bare `has`) --
    /// no argument has been parsed yet, so **in jq mode** this still rewinds
    /// to `start_pos` and returns `Ok(None)`, deliberately reusing
    /// [`Self::try_parse_builtin`]'s own "not this builtin after all"
    /// contract so the caller's existing `else { self
    /// .parse_func_call_or_error() }` fallback (already present at every
    /// call site through [`Self::parse_primary_inner`]) does the
    /// delegation; the rewind is a cheap arity-0 reparse here since nothing
    /// was parsed to discard.
    ///
    /// On a wrong-arity shape at the **second** checkpoint (`has(1;2)`,
    /// `has(1 2)`, ...) an argument *has* already been parsed, so **in jq
    /// mode** this instead routes it through
    /// [`Self::builtin_wrong_arity_or_expect`] rather than rewinding and
    /// discarding it (#2749): rewinding here re-scanned the same argument
    /// text from `start_pos` on every enclosing failure, `O(2^depth)` when
    /// nested (`"has(".repeat(d) + "1" + ";2)".repeat(d)` cost `2^d`
    /// re-parses) -- the identical shape #2686 already fixed for the eight
    /// dedicated special-form parsers, surviving here only because this
    /// checkpoint's `Result<Option<Expr>, ParseError>` contract had no slot
    /// for an already-parsed argument until #2807's parking field existed.
    ///
    /// A genuine syntax error *inside* the argument expression itself
    /// (`has(1 +)`) still propagates as a raw ParseError unchanged from
    /// either checkpoint -- only the two structural checkpoints below ever
    /// divert, mirroring [`Self::zero_arity_or_wrong_arity_call`]'s own
    /// peek-based precision rather than a blanket catch-and-retry.
    ///
    /// yq mode never rewinds or parks at either checkpoint, matching every
    /// member of this family's identical carve-out: real yq has no
    /// name/arity resolution vocabulary at all, so jq's own "X/N is not
    /// defined" wording would be a new divergence there, not a fix -- yq
    /// mode keeps the pre-#2237 raw ParseError unchanged.
    fn parse_required_single_arg(&mut self, start_pos: usize) -> Result<Option<Expr>, ParseError> {
        self.skip_ws();
        // #2391: `expect_or_none` -- yq mode's own not-a-rewind-case raises
        // the identical error the pre-#2237 unconditional `self.expect('(')?`
        // did, same as before this helper existed.
        if let Err(early) = self.expect_or_none('(', start_pos) {
            return early;
        }
        self.next();
        self.skip_ws();
        let arg = self.parse_expr()?;
        self.skip_ws();
        if self.peek() != Some(')') {
            return self.builtin_wrong_arity_or_expect(start_pos, ')', vec![arg]);
        }
        self.next();
        Ok(Some(arg))
    }

    /// [`Self::parse_required_single_arg`]'s two-argument sibling, `(a; b)`, for `skip` and
    /// `with_dtf`. No `(` at all is a wrong-arity call before any argument exists (#2807), and
    /// each argument is a full expression, comma generators included (#2863).
    fn parse_required_two_args(
        &mut self,
        start_pos: usize,
    ) -> Result<Option<(Expr, Expr)>, ParseError> {
        self.skip_ws();
        if let Err(early) = self.expect_or_none('(', start_pos) {
            return early;
        }
        self.next();
        self.skip_ws();
        let first = self.parse_expr()?;
        self.skip_ws();
        if self.peek() != Some(';') {
            return self.builtin_wrong_arity_or_expect(start_pos, ';', vec![first]);
        }
        self.next();
        self.skip_ws();
        let second = self.parse_expr()?;
        self.skip_ws();
        if self.peek() != Some(')') {
            return self.builtin_wrong_arity_or_expect(start_pos, ')', vec![first, second]);
        }
        self.next();
        Ok(Some((first, second)))
    }

    /// [`Self::parse_required_two_args`] for a builtin whose yq reading also takes a comma (#6769,
    /// see [`Self::split_yq_comma_arguments`]): `with_dtf("layout", body)`.
    fn parse_required_two_args_or_comma(
        &mut self,
        start_pos: usize,
    ) -> Result<Option<(Expr, Expr)>, ParseError> {
        self.skip_ws();
        if let Err(early) = self.expect_or_none('(', start_pos) {
            return early;
        }
        self.next();
        self.skip_ws();
        let first = self.parse_expr()?;
        self.skip_ws();
        let first = if self.peek() == Some(')') {
            match self.split_yq_comma_arguments("with_dtf", first) {
                Ok(pair) => {
                    self.next();
                    return Ok(Some(pair));
                }
                Err(first) => first,
            }
        } else {
            first
        };
        if self.peek() != Some(';') {
            return self.builtin_wrong_arity_or_expect(start_pos, ';', vec![first]);
        }
        self.next();
        self.skip_ws();
        let second = self.parse_expr()?;
        self.skip_ws();
        if self.peek() != Some(')') {
            return self.builtin_wrong_arity_or_expect(start_pos, ')', vec![first, second]);
        }
        self.next();
        Ok(Some((first, second)))
    }

    /// #2036 Direction 3: entry point for every *fixed*-arity special form
    /// (`limit`, `until`, `while`, `repeat`, `range`, `first`, `last`,
    /// `error`). `parse_original` is the keyword's own dedicated parser
    /// (`Self::parse_limit_expr`, etc.), tried first always -- unaffected
    /// on a program with no matching `def` anywhere (the `shadowable_defs`
    /// fast-reject below is the entire cost there, no double-parse at all).
    ///
    /// A shadowing `def` is not restricted to the builtin's own arity real
    /// jq's grammar happens to accept (confirmed live: `def until(a;b;c):
    /// "s"; until(1;2;3)` is `"s"` in real jq, even though `until/2` is the
    /// *only* shape `parse_until_expr` itself parses). When `name` is a
    /// shadow candidate but `parse_original` fails outright -- the written
    /// arity doesn't match what the dedicated parser accepts -- that
    /// failure is *not* propagated: this rewinds to `start_pos` and falls
    /// back to an ordinary generic call with no `builtin_fallback` at all,
    /// deferring entirely to `resolve.rs` to decide whether the result is
    /// a real `def` at that arity, a real jq builtin at some *other* arity
    /// (`is_jq_builtin`), or genuinely unresolvable -- the same three-way
    /// split every ordinary call already gets.
    fn parse_shadowable_special_form(
        &mut self,
        start_pos: usize,
        name: &str,
        parse_original: impl FnOnce(&mut Self) -> Result<Expr, ParseError>,
    ) -> Result<Expr, ParseError> {
        let call = if !self.shadowable_defs.contains(name) {
            parse_original(self)?
        } else {
            match parse_original(self) {
                Ok(original) => Self::wrap_shadowable_call(name, original),
                Err(e) => self.retry_shadow_candidate_as_generic_call(start_pos, e)?,
            }
        };
        // #5612: every special form here is a `Term` in the grammar it follows, so a trailing
        // `.x`/`[0]`/`[]` binds to the call (`first(.a[]).id`, `range(3).x`, `error.y`,
        // `filter(f)[0]`). yq mode reaches only the names yq's own lexer accepts, the rest being
        // refused by `reject_unless_jq_extensions` first. A call that already took its postfix
        // (a wrong-arity rewind) has none left to take.
        self.parse_postfix(call)
    }

    /// #2036: shared by every arity-mismatch recovery path (the special
    /// forms above, and [`Self::try_parse_builtin`]'s own call site) --
    /// `original_err` is whatever the keyword's own dedicated parser failed
    /// with. Two safeguards found and fixed during this fix's own review,
    /// both live-verified against real jq:
    ///
    /// - **A genuinely empty `NAME()`** must stay a syntax error, not
    ///   silently become a valid zero-arg call: [`Self::parse_func_call_or_error`]'s
    ///   own empty-arg-list leniency exists for the ordinary "just call
    ///   `foo`" case, not this one -- confirmed live, `def not: 1; not()`
    ///   parsed as `1` (exit 0) here before this check, where real jq
    ///   raises `syntax error, unexpected ')'` (exit 3) for *every* name,
    ///   shadowed or not (matching #2110's own established empty-parens
    ///   rejection for the non-shadow-candidate case). Detected by peeking
    ///   for `(` immediately followed by `)` at `start_pos` -- if so,
    ///   `original_err` (whatever the specialized parser's own failure was,
    ///   typically an "expected expression" complaint from trying to parse
    ///   nothing) is propagated instead of attempting the fallback at all.
    /// - **A bounded retry budget**: unlike the successful-parse path
    ///   ([`Self::wrap_shadowable_call`]), there is no already-built AST to
    ///   derive arguments from when the specialized parser fails -- the
    ///   fallback genuinely has to re-parse `input[start_pos..]` from
    ///   scratch. If every level of a deeply nested, *arity-mismatched*
    ///   shadow candidate (`def until(a;b;c): ...` nested inside itself)
    ///   also fails its own specialized parse, each level's fallback
    ///   reparse walks every nested level again, compounding into the same
    ///   `O(2^depth)` blowup [`Self::wrap_shadowable_call`]'s own doc
    ///   comment describes for the (now-fixed) successful-parse case --
    ///   confirmed live as a real, if far more contrived, second instance
    ///   of the same denial-of-service shape. `shadow_retry_budget`
    ///   (initialized once per `Parser`, decremented every time this
    ///   fallback is actually attempted) bounds the *total* number of such
    ///   reparses across the whole program to a small constant, keeping the
    ///   worst case linear instead of exponential -- past the budget,
    ///   `original_err` is propagated instead, the same as if `name` had
    ///   never been a shadow candidate at all.
    ///
    ///   **#2807 corrected "ordinary, non-adversarial programs never come
    ///   close to exhausting it."** They did: every wrong-arity call to one
    ///   of `try_parse_builtin`'s 27 multi-argument and optional-arity
    ///   builtins under a shadowing `def` arrived here, so 65 flat
    ///   `def test(a;b;c): a; test(1;2;3)` calls, or 7 nested ones, spent
    ///   the whole budget and rejected a program jq 1.7.1 accepts. Those
    ///   arms resolve their own wrong-arity calls now
    ///   ([`Self::builtin_wrong_arity_or_expect`]) and never reach this
    ///   function unless their own argument parse fails first. What is
    ///   left here is a shadow candidate whose dedicated parser failed for
    ///   a reason that is *not* an argument boundary it can resolve in
    ///   place: a genuine syntax error inside an argument, where the retry
    ///   only re-reports the same error and exhausting the budget changes
    ///   nothing but the error text. The formerly comma-restricted count
    ///   arguments of `limit`/`nth`/`skip` now parse in place (#2863).
    fn retry_shadow_candidate_as_generic_call(
        &mut self,
        start_pos: usize,
        original_err: ParseError,
    ) -> Result<Expr, ParseError> {
        if self.peek_after_keyword_at_is_empty_parens(start_pos) {
            return Err(original_err);
        }
        let Some(remaining) = self.shadow_retry_budget.checked_sub(1) else {
            return Err(original_err);
        };
        self.shadow_retry_budget = remaining;
        self.pos = start_pos;
        self.parse_func_call_or_error()
    }

    /// Whether `input[pos..]` is `IDENT` immediately followed by `(` then
    /// `)` with nothing but whitespace between -- a genuinely empty
    /// argument list, as opposed to `(` followed by a real (if malformed)
    /// expression. `pos` must be the position *before* the identifier.
    fn peek_after_keyword_at_is_empty_parens(&self, pos: usize) -> bool {
        let after_ident = pos + self.ident_text_at(pos).len();
        let rest = self.input[after_ident..].trim_start_matches(is_program_whitespace);
        let Some(rest) = rest.strip_prefix('(') else {
            return false;
        };
        rest.trim_start_matches(is_program_whitespace)
            .starts_with(')')
    }

    /// #2036 Direction 3: wrap a *successfully*-parsed `original` -- the
    /// keyword's own dedicated parse -- as `Expr::FuncCall { name, args:
    /// vec![], builtin_fallback: Some(original) }`. [`super::resolve::check`]
    /// is the sole consumer: once it knows whether this exact `(name,
    /// arity)` is genuinely a `def` in scope at this position, it either
    /// populates `args` for real (moved out of `original`, not cloned --
    /// see `resolve.rs`'s own `builtin_fallback_into_args`) for a real
    /// shadowing call, or substitutes `original` back into the node whole
    /// (not shadowed after all).
    ///
    /// **`args` deliberately starts empty here, not populated from
    /// `original`'s own children.** An earlier version of this function
    /// cloned them out at parse time instead -- correct, but with a cost
    /// that compounds *exponentially* with nesting depth even though no
    /// source text is re-parsed: every nesting level's node holds both
    /// `args` *and* `builtin_fallback`, each an independent full copy of
    /// everything below it, so the node's own retained size roughly doubles
    /// per level, and cloning a subtree of size `2^depth` at each of
    /// `depth` levels sums back to `O(2^depth)` total. Confirmed live during
    /// this fix's own review as a genuine parser-level denial-of-service:
    /// `def first: .; first(first(first(...)))` took ~0.8s to *parse* at 20
    /// levels of nesting, well under `MAX_EXPR_DEPTH`. Leaving `args` empty
    /// until `resolve.rs` actually needs it (`super::resolve::UnresolvedCall`'s
    /// own arity check reads `builtin_fallback`'s shape directly instead of
    /// `args.len()` whenever `args` is still empty) means no sub-expression
    /// is ever duplicated at parse time at all.
    fn wrap_shadowable_call(name: &str, original: Expr) -> Expr {
        // #2036 review round 2: only wrap a shape `resolve.rs`'s
        // `builtin_fallback_arity`/`builtin_fallback_into_args` actually
        // know how to read back -- the exact set of shapes the 8 dedicated
        // special-form parsers and `try_parse_builtin` can hand back on
        // success. `original` is *not* always one of these: #2110/#2237's
        // own internal `rewind_to_wrong_arity_call` lets a dedicated parser
        // (e.g. `parse_until_expr` on a wrong-arity call) return `Ok` over
        // an already-generic `parse_func_call_or_error` + postfix result
        // instead of `Err` -- a plain `Expr::FuncCall`, or any postfix
        // wrapping of one (`Expr::IndexExpr`, `Expr::Optional`, ...).
        // Wrapping *that* as a `builtin_fallback` left no matching arm in
        // `builtin_fallback_arity`/`_into_args` (both fell to their
        // wildcard, silently computing arity 0 and discarding the real
        // args) -- confirmed live: `def until: "s"; until(error("boom"))`
        // returned `"s"`, discarding the error entirely, where real jq
        // raises `until/1 is not defined`. There is no builtin
        // interpretation left to preserve in that case -- the dedicated
        // parser itself already gave up and fell through to a generic call
        // -- so it is returned as-is, unwrapped, and resolved exactly like
        // any other ordinary call site.
        let is_recognized_special_form_shape = matches!(
            original,
            Expr::Not
                | Expr::Limit { .. }
                | Expr::Until { .. }
                | Expr::While { .. }
                | Expr::Repeat(_)
                | Expr::FirstExpr(_)
                | Expr::LastExpr(_)
                | Expr::Range { .. }
                | Expr::Error(_)
                | Expr::Builtin(_)
                | Expr::Break(_)
        ) || matches!(&original, Expr::Paren(inner) if matches!(**inner, Expr::Range { .. }))
            || join_expr_arity(&original).is_some()
            || nwise_fallback_arity(&original).is_some();
        if !is_recognized_special_form_shape {
            return original;
        }
        Expr::FuncCall {
            name: name.to_string(),
            args: Vec::new(),
            builtin_fallback: Some(Box::new(original)),
        }
    }

    /// #7739: in a program that may `def` one of [`OPERATOR_CALL_NAMES`], wrap
    /// the operator node `expr` the parser just built as the call jq compiles
    /// it into, with `expr` itself as the `builtin_fallback`, so that
    /// [`super::resolve::check`] makes it that call when a `def` of the name and
    /// arity is in scope and puts `expr` back otherwise (as for #2036's special
    /// forms). Constant-folded operands, which jq never calls on, and a format
    /// with no `@name` are left alone. Out of line, so the recursive-descent
    /// frames that call it hold no more than the node they hand over (#5629).
    #[inline(never)]
    fn shadowed(&self, mut expr: Expr) -> Expr {
        self.shadow_operator(&mut expr);
        expr
    }

    /// [`Self::shadowed`]'s rule for one node, in place.
    fn shadow_operator(&self, expr: &mut Expr) {
        if !self.shadows_operators {
            return;
        }
        let name = match &*expr {
            Expr::Arithmetic {
                op, left, right, ..
            } => {
                if is_fold_constant(left) && is_fold_constant(right) {
                    return;
                }
                arith_call_name(op)
            }
            Expr::Compare { op, left, right } => {
                if is_fold_constant(left) && is_fold_constant(right) {
                    return;
                }
                compare_call_name(op)
            }
            Expr::Negate(_) => "_negate",
            Expr::RecursiveDescent => "recurse",
            Expr::Format(format) if format_call_argument(format).is_some() => "format",
            Expr::Assign { .. } => "_assign",
            Expr::Update { .. } => "_modify",
            _ => return,
        };
        if !self.shadowable_defs.contains(name) {
            return;
        }
        let original = core::mem::replace(expr, Expr::Identity);
        *expr = Expr::FuncCall {
            name: name.to_string(),
            args: Vec::new(),
            builtin_fallback: Some(Box::new(original)),
        };
    }

    /// #7739: an update-assignment as jq's `gen_update` and
    /// `gen_definedor_assign` compile it, when the program may `def` `_modify`
    /// or the operator's own call: `value as $tmp | path |= (. op $tmp)` (or
    /// `(. // $tmp)` for `//=`), with `|=` and `op` each a shadow candidate.
    /// Every other assignment is left as built.
    #[inline(never)]
    fn shadowed_update_assignment(&self, mut expr: Expr) -> Expr {
        self.shadow_update_assignment(&mut expr);
        expr
    }

    /// [`Self::shadowed_update_assignment`]'s rule, in place.
    fn shadow_update_assignment(&self, expr: &mut Expr) {
        if !self.shadows_operators {
            return;
        }
        let modify = self.shadowable_defs.contains("_modify");
        let wanted = match &*expr {
            Expr::CompoundAssign { op, .. } => {
                modify
                    || self
                        .shadowable_defs
                        .contains(arith_call_name(&assign_arith_op(op)))
            }
            Expr::AlternativeAssign { .. } => modify,
            _ => false,
        };
        if !wanted {
            return;
        }
        let tmp = || Box::new(Expr::Var(UPDATE_TMP_VAR.to_string()));
        let (path, value, mut update) = match core::mem::replace(expr, Expr::Identity) {
            Expr::CompoundAssign { op, path, value } => {
                let update = Expr::Arithmetic {
                    op: assign_arith_op(&op),
                    left: Box::new(Expr::Identity),
                    right: tmp(),
                    settle: ArithSettleMemo::default(),
                };
                (path, value, update)
            }
            Expr::AlternativeAssign { path, value } => (
                path,
                value,
                Expr::Alternative(Box::new(Expr::Identity), tmp()),
            ),
            other => unreachable!("only an update-assignment is wanted: {other:?}"),
        };
        self.shadow_operator(&mut update);
        let mut body = Expr::Update {
            path,
            filter: Box::new(update),
        };
        self.shadow_operator(&mut body);
        *expr = Expr::As {
            expr: value,
            var: UPDATE_TMP_VAR.to_string(),
            body: Box::new(body),
        };
    }

    /// #7739: a string with interpolations as jq's grammar builds it when the
    /// program may `def` `format` or `_plus`: `"" + (E | format(F))`, then `+`
    /// each literal and slot in turn, the literal text before the first slot
    /// folded into that `""` (`gen_binop` folds two constants), `F` the
    /// format the string is prefixed with or `text`. Otherwise `string` as
    /// [`Self::apply_format_to_interpolation`] has always built it.
    #[inline(never)]
    fn finish_string(&self, string: Expr, format: Option<&Expr>) -> Expr {
        let rebuild = self.shadows_operators
            && (self.shadowable_defs.contains("format") || self.shadowable_defs.contains("_plus"));
        let parts = match string {
            Expr::StringInterpolation(parts) if rebuild => parts,
            string => {
                return match format {
                    Some(format) => Self::apply_format_to_interpolation(string, format),
                    None => string,
                }
            }
        };
        let format = format.cloned().unwrap_or(Expr::Format(FormatType::Text));
        let mut text = String::new();
        let mut built: Option<Expr> = None;
        let plus = |left: Expr, right: Expr| {
            let mut sum = Expr::Arithmetic {
                op: ArithOp::Add,
                left: Box::new(left),
                right: Box::new(right),
                settle: ArithSettleMemo::default(),
            };
            self.shadow_operator(&mut sum);
            sum
        };
        for part in parts {
            match part {
                StringPart::Literal(literal) => match built.take() {
                    None => text.push_str(&literal),
                    Some(left) => {
                        built = Some(plus(left, Expr::Literal(Literal::String(literal.into()))));
                    }
                },
                StringPart::Expr(slot) => {
                    let left = built.take().unwrap_or_else(|| {
                        Expr::Literal(Literal::String(core::mem::take(&mut text).into()))
                    });
                    let mut applied = format.clone();
                    self.shadow_operator(&mut applied);
                    built = Some(plus(left, Expr::pipe(vec![*slot, applied])));
                }
            }
        }
        built.unwrap_or_else(|| Expr::Literal(Literal::String(text.into())))
    }

    /// The bare identifier text starting at `pos`, independent of how far
    /// parsing may have since advanced past it. Some builtins consume their
    /// own argument list as part of being recognized (`ltrimstr(s)`), so
    /// `self.pos` after a successful [`Self::try_parse_builtin`] call can
    /// cover far more than just the keyword itself -- this re-derives just
    /// the identifier from `input`, the same span [`collect_def_names`]
    /// itself would have captured for a `def` of the same name.
    fn ident_text_at(&self, pos: usize) -> &'a str {
        let rest = &self.input[pos..];
        let end = rest
            .char_indices()
            .find(|&(_, c)| !is_ident_continue_char(c))
            .map_or(rest.len(), |(i, _)| i);
        &rest[..end]
    }

    /// The rest of jq's libm surface (#3042), table-driven from
    /// [`Libm1::ALL`]/[`Libm2::ALL`]/[`Libm3::ALL`] so a new function is a
    /// row there rather than another hand-copied keyword arm. Each arity
    /// follows the arm it generalises: a unary name parses like `asin`, a
    /// two-argument one like `pow` (with #2807's `expect_or_none` rewind and
    /// #2391's `builtin_wrong_arity_or_expect` checkpoints), and `fma` is
    /// the same shape with one more `;`. Every name is jq-only surface real
    /// yq's lexer rejects, so all of it sits behind `--jq-extensions`.
    fn try_parse_libm_builtin(&mut self) -> Result<Option<Builtin>, ParseError> {
        for (name, f) in Libm1::ALL {
            if self.matches_keyword(name) {
                self.reject_unless_jq_extensions(name)?;
                self.consume_keyword(name);
                return Ok(Some(Builtin::Libm1(f)));
            }
        }
        for (name, f) in Libm2::ALL {
            if !self.matches_keyword(name) {
                continue;
            }
            self.reject_unless_jq_extensions(name)?;
            let keyword_start = self.pos;
            self.consume_keyword(name);
            self.skip_ws();
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let a = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(';') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ';', vec![a]);
            }
            self.next();
            self.skip_ws();
            let b = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![a, b]);
            }
            self.next();
            return Ok(Some(Builtin::Libm2(f, Box::new(a), Box::new(b))));
        }
        for (name, f) in Libm3::ALL {
            if !self.matches_keyword(name) {
                continue;
            }
            self.reject_unless_jq_extensions(name)?;
            let keyword_start = self.pos;
            self.consume_keyword(name);
            self.skip_ws();
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let a = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(';') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ';', vec![a]);
            }
            self.next();
            self.skip_ws();
            let b = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(';') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ';', vec![a, b]);
            }
            self.next();
            self.skip_ws();
            let c = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![a, b, c]);
            }
            self.next();
            return Ok(Some(Builtin::Libm3(
                f,
                Box::new(a),
                Box::new(b),
                Box::new(c),
            )));
        }
        Ok(None)
    }

    /// Try to parse a builtin function.
    /// Returns Some(Builtin) if a builtin was parsed, None if not a builtin.
    fn try_parse_builtin(&mut self) -> Result<Option<Builtin>, ParseError> {
        // Type functions (no arguments)
        if self.matches_keyword("type") {
            self.consume_keyword("type");
            return Ok(Some(Builtin::Type));
        }
        if self.matches_keyword("isnull") {
            self.reject_unless_jq_extensions("isnull")?;
            self.consume_keyword("isnull");
            return Ok(Some(Builtin::IsNull));
        }
        if self.matches_keyword("isboolean") {
            self.reject_unless_jq_extensions("isboolean")?;
            self.consume_keyword("isboolean");
            return Ok(Some(Builtin::IsBoolean));
        }
        if self.matches_keyword("isnumber") {
            self.reject_unless_jq_extensions("isnumber")?;
            self.consume_keyword("isnumber");
            return Ok(Some(Builtin::IsNumber));
        }
        if self.matches_keyword("isstring") {
            self.reject_unless_jq_extensions("isstring")?;
            self.consume_keyword("isstring");
            return Ok(Some(Builtin::IsString));
        }
        if self.matches_keyword("isarray") {
            self.reject_unless_jq_extensions("isarray")?;
            self.consume_keyword("isarray");
            return Ok(Some(Builtin::IsArray));
        }
        if self.matches_keyword("isobject") {
            self.reject_unless_jq_extensions("isobject")?;
            self.consume_keyword("isobject");
            return Ok(Some(Builtin::IsObject));
        }

        // Type filter functions (select by type)
        if self.matches_keyword("values") {
            self.reject_unless_jq_extensions("values")?;
            self.consume_keyword("values");
            return Ok(Some(Builtin::Values));
        }
        if self.matches_keyword("nulls") {
            self.reject_unless_jq_extensions("nulls")?;
            self.consume_keyword("nulls");
            return Ok(Some(Builtin::Nulls));
        }
        if self.matches_keyword("booleans") {
            self.reject_unless_jq_extensions("booleans")?;
            self.consume_keyword("booleans");
            return Ok(Some(Builtin::Booleans));
        }
        if self.matches_keyword("numbers") {
            self.reject_unless_jq_extensions("numbers")?;
            self.consume_keyword("numbers");
            return Ok(Some(Builtin::Numbers));
        }
        // Note: "strings" must be checked before "string" in any other context
        if self.matches_keyword("strings") {
            self.reject_unless_jq_extensions("strings")?;
            self.consume_keyword("strings");
            return Ok(Some(Builtin::Strings));
        }
        if self.matches_keyword("arrays") {
            self.reject_unless_jq_extensions("arrays")?;
            self.consume_keyword("arrays");
            return Ok(Some(Builtin::Arrays));
        }
        if self.matches_keyword("objects") {
            self.reject_unless_jq_extensions("objects")?;
            self.consume_keyword("objects");
            return Ok(Some(Builtin::Objects));
        }
        if self.matches_keyword("iterables") {
            self.reject_unless_jq_extensions("iterables")?;
            self.consume_keyword("iterables");
            return Ok(Some(Builtin::Iterables));
        }
        if self.matches_keyword("scalars") {
            self.reject_unless_jq_extensions("scalars")?;
            self.consume_keyword("scalars");
            return Ok(Some(Builtin::Scalars));
        }
        // Additional numeric type filters
        if self.matches_keyword("normals") {
            self.reject_unless_jq_extensions("normals")?;
            self.consume_keyword("normals");
            return Ok(Some(Builtin::Normals));
        }
        if self.matches_keyword("finites") {
            self.reject_unless_jq_extensions("finites")?;
            self.consume_keyword("finites");
            return Ok(Some(Builtin::Finites));
        }

        // Length & keys (no arguments)
        if self.matches_keyword("length") {
            self.consume_keyword("length");
            return Ok(Some(Builtin::Length));
        }
        if self.matches_keyword("utf8bytelength") {
            self.reject_unless_jq_extensions("utf8bytelength")?;
            self.consume_keyword("utf8bytelength");
            return Ok(Some(Builtin::Utf8ByteLength));
        }
        if self.matches_keyword("keys_unsorted") {
            self.reject_unless_jq_extensions("keys_unsorted")?;
            // Check keys_unsorted before keys
            self.consume_keyword("keys_unsorted");
            return Ok(Some(Builtin::KeysUnsorted));
        }
        if self.matches_keyword("keys") {
            self.consume_keyword("keys");
            // In Yq mode, `keys` returns document order (like yq) instead of sorted (like jq)
            // Use `keys_unsorted` in jq mode to get document order
            return Ok(Some(if self.mode == ParserMode::Yq {
                Builtin::KeysUnsorted
            } else {
                Builtin::Keys
            }));
        }

        // has(expr) - takes an argument
        if self.matches_keyword("has") {
            let keyword_start = self.pos;
            self.consume_keyword("has");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|arg| Builtin::Has(Box::new(arg))));
        }

        // Selection functions
        if self.matches_keyword("select") {
            let keyword_start = self.pos;
            self.consume_keyword("select");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|cond| Builtin::Select(Box::new(cond))));
        }
        if self.matches_keyword("empty") {
            self.reject_unless_jq_extensions("empty")?;
            self.consume_keyword("empty");
            return Ok(Some(Builtin::Empty));
        }

        // Process control (#791)
        if self.matches_keyword("halt_error") {
            self.reject_unless_jq_extensions("halt_error")?;
            // Check halt_error before halt so "halt_error" isn't parsed as
            // "halt" followed by a stray "_error".
            let keyword_start = self.pos;
            self.consume_keyword("halt_error");
            self.skip_ws();
            if self.peek() == Some('(') {
                self.next();
                self.skip_ws();
                let code = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![code]);
                }
                self.next();
                return Ok(Some(Builtin::HaltErrorCode(Box::new(code))));
            }
            return Ok(Some(Builtin::HaltError));
        }
        if self.matches_keyword("halt") {
            self.reject_unless_jq_extensions("halt")?;
            self.consume_keyword("halt");
            return Ok(Some(Builtin::Halt));
        }
        if self.matches_keyword("stderr") {
            self.reject_unless_jq_extensions("stderr")?;
            self.consume_keyword("stderr");
            return Ok(Some(Builtin::Stderr));
        }

        // Map functions
        if self.matches_keyword("map_values") {
            // Check map_values before map
            let keyword_start = self.pos;
            self.consume_keyword("map_values");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|f| Builtin::MapValues(Box::new(f))));
        }
        if self.matches_keyword("map") {
            let keyword_start = self.pos;
            self.consume_keyword("map");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|f| Builtin::Map(Box::new(f))));
        }

        // Reduction functions (no arguments)
        // Note: If followed by '(', these should be parsed as user-defined function calls
        if self.matches_keyword("add") && !self.peek_after_keyword_is_paren("add") {
            self.reject_unless_jq_extensions("add")?;
            self.consume_keyword("add");
            return Ok(Some(Builtin::Add));
        }
        // any, any(cond), any(gen; cond). Bare `any` is real yq's own token; the predicate
        // forms are jq-only surface (yq's grammar takes no argument, `bad expression`), so in
        // yq mode they are gated behind `--jq-extensions` like `min_by` (#2005), before the
        // arguments are read so the rejection names this call, not something nested in it.
        if self.matches_keyword("any") {
            let keyword_start = self.pos;
            self.consume_keyword("any");
            if self.opens_argument() {
                self.reject_unless_jq_extensions_at("any(f)", keyword_start)?;
                self.next();
                self.skip_ws();
                let f = self.parse_expr()?;
                self.skip_ws();
                if self.peek() == Some(';') {
                    self.next();
                    self.skip_ws();
                    let cond = self.parse_expr()?;
                    self.skip_ws();
                    if self.peek() != Some(')') {
                        return self.builtin_wrong_arity_or_expect(
                            keyword_start,
                            ')',
                            vec![f, cond],
                        );
                    }
                    self.next();
                    return Ok(Some(Builtin::AnyCond(Box::new(f), Box::new(cond))));
                }
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![f]);
                }
                self.next();
                return Ok(Some(Builtin::AnyF(Box::new(f))));
            }
            return Ok(Some(Builtin::Any));
        }
        // all, all(cond), all(gen; cond): gated the same way as `any` above (#2005).
        if self.matches_keyword("all") {
            let keyword_start = self.pos;
            self.consume_keyword("all");
            if self.opens_argument() {
                self.reject_unless_jq_extensions_at("all(f)", keyword_start)?;
                self.next();
                self.skip_ws();
                let f = self.parse_expr()?;
                self.skip_ws();
                if self.peek() == Some(';') {
                    self.next();
                    self.skip_ws();
                    let cond = self.parse_expr()?;
                    self.skip_ws();
                    if self.peek() != Some(')') {
                        return self.builtin_wrong_arity_or_expect(
                            keyword_start,
                            ')',
                            vec![f, cond],
                        );
                    }
                    self.next();
                    return Ok(Some(Builtin::AllCond(Box::new(f), Box::new(cond))));
                }
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![f]);
                }
                self.next();
                return Ok(Some(Builtin::AllF(Box::new(f))));
            }
            return Ok(Some(Builtin::All));
        }
        // yq's own predicate forms of `any`/`all` (#3966): `any_c(f)` / `all_c(f)`. Real yq has no
        // jq-style `any(f)`, so these are not `--jq-extensions` surface -- they are native, and
        // yq mode only (jq 1.7.1 has no `any_c`; there they stay an undefined call). Captured
        // from yq v4.53.3: the predicate's *first* output decides an element and an element
        // whose predicate yields nothing is skipped, after the whole predicate has run (see
        // `eval::any_c_predicate`, built at evaluation so the call keeps `f` as written for a
        // shadowing `def`); arguments after the first are never
        // evaluated and the form then behaves as a predicate that yields nothing (`any_c(.; .)`
        // is `false`, `all_c(.; .)` is `true`, over an array).
        if self.mode == ParserMode::Yq
            && (self.matches_keyword("any_c") || self.matches_keyword("all_c"))
        {
            let is_any = self.matches_keyword("any_c");
            let keyword = if is_any { "any_c" } else { "all_c" };
            let keyword_start = self.pos;
            self.consume_keyword(keyword);
            self.skip_ws();
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let f = self.parse_expr()?;
            self.skip_ws();
            // The first extra argument is kept, so a shadowing `def any_c(f; g)` finds its
            // arity and arguments; any later ones are parsed and dropped.
            let mut extra: Option<Box<Expr>> = None;
            while self.peek() == Some(';') {
                self.next();
                self.skip_ws();
                let arg = self.parse_expr()?;
                self.skip_ws();
                extra.get_or_insert_with(|| Box::new(arg));
            }
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![f]);
            }
            self.next();
            let f = Box::new(f);
            return Ok(Some(if is_any {
                Builtin::AnyC(f, extra)
            } else {
                Builtin::AllC(f, extra)
            }));
        }
        if self.matches_keyword("min_by") {
            // Check min_by before min
            self.reject_unless_jq_extensions("min_by")?;
            let keyword_start = self.pos;
            self.consume_keyword("min_by");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|f| Builtin::MinBy(Box::new(f))));
        }
        if self.matches_keyword("min") && !self.peek_after_keyword_is_paren("min") {
            self.consume_keyword("min");
            return Ok(Some(Builtin::Min));
        }
        if self.matches_keyword("max_by") {
            // Check max_by before max
            self.reject_unless_jq_extensions("max_by")?;
            let keyword_start = self.pos;
            self.consume_keyword("max_by");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|f| Builtin::MaxBy(Box::new(f))));
        }
        if self.matches_keyword("max") && !self.peek_after_keyword_is_paren("max") {
            self.consume_keyword("max");
            return Ok(Some(Builtin::Max));
        }

        // in(obj) - takes an argument (note: "in" is also sometimes used differently in jq)
        // We parse it with required parentheses
        if self.matches_keyword("in") {
            self.reject_unless_jq_extensions("in")?;
            let keyword_start = self.pos;
            self.consume_keyword("in");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|obj| Builtin::In(Box::new(obj))));
        }

        // IN(s) - true if any output of s equals the current value
        // IN(src; s) - true if any output of src equals any output of s
        if self.matches_keyword("IN") {
            self.reject_unless_jq_extensions("IN")?;
            let keyword_start = self.pos;
            self.consume_keyword("IN");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`IN` alone is `IN/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let first = self.parse_expr()?;
            self.skip_ws();
            if self.peek() == Some(';') {
                self.next();
                self.skip_ws();
                let s = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![first, s]);
                }
                self.next();
                return Ok(Some(Builtin::UpperInSrc(Box::new(first), Box::new(s))));
            }
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![first]);
            }
            self.next();
            return Ok(Some(Builtin::UpperIn(Box::new(first))));
        }

        // Phase 5: String Functions
        // Real yq's lexer rejects `ascii_downcase`/`ascii_upcase` outright
        // ("invalid input text") -- they're jq's own spellings, gated behind
        // `--jq-extensions` like the rest of the jq-only surface (#1512,
        // #2462).
        if self.matches_keyword("ascii_downcase") {
            self.reject_unless_jq_extensions("ascii_downcase")?;
            self.consume_keyword("ascii_downcase");
            return Ok(Some(Builtin::AsciiDowncase));
        }
        if self.matches_keyword("ascii_upcase") {
            self.reject_unless_jq_extensions("ascii_upcase")?;
            self.consume_keyword("ascii_upcase");
            return Ok(Some(Builtin::AsciiUpcase));
        }
        // `downcase`/`upcase` are real yq v4.53.3 builtins (not jq's own --
        // jq has no such names), so they're reference surface rather than an
        // extension: always on in yq mode, never recognized in jq mode
        // (falls through to jq's own "downcase/0 is not defined") (#2462).
        if self.mode == ParserMode::Yq && self.matches_keyword("downcase") {
            self.consume_keyword("downcase");
            return Ok(Some(Builtin::Downcase));
        }
        if self.mode == ParserMode::Yq && self.matches_keyword("upcase") {
            self.consume_keyword("upcase");
            return Ok(Some(Builtin::Upcase));
        }
        // `sort_keys(f)` is a real yq v4.53.3 builtin with no jq equivalent
        // (jq 1.7.1 also reports "sort_keys/1 is not defined") -- the same
        // always-on-in-yq-mode, never-in-jq-mode pattern `downcase`/
        // `upcase` above already use (#2855).
        // #4213: yq also spells it `sortKeys`.
        if self.mode == ParserMode::Yq
            && (self.matches_keyword("sort_keys") || self.matches_keyword("sortKeys"))
        {
            let keyword_start = self.pos;
            if self.matches_keyword("sortKeys") {
                self.consume_keyword("sortKeys");
            } else {
                self.consume_keyword("sort_keys");
            }
            self.skip_ws();
            if self.peek() != Some('(') {
                // Confirmed live against yq v4.53.3: a bare `sort_keys`
                // (no parens at all) is a *runtime* error --
                // "'sort_keys' expects 1 arg but received none", exit 1
                // -- not a parse-time one, so `Builtin::SortKeys(None)`
                // parses cleanly here and `builtin_sort_keys` raises it
                // at evaluation instead.
                return Ok(Some(Builtin::SortKeys(None)));
            }
            self.next(); // consume '('
            self.skip_ws();
            if self.peek() == Some(')') {
                self.next();
                // `sort_keys()` (empty parens) is the identical "received
                // none" runtime error -- confirmed live.
                return Ok(Some(Builtin::SortKeys(None)));
            }
            let path = self.parse_expr()?;
            self.skip_ws();
            // yq mode accepts (and ignores) any further `; expr` arguments
            // -- confirmed live against yq v4.53.3: `sort_keys(.; .; .)`
            // parses and behaves identically to `sort_keys(.)`, the same
            // leniency #1122 established for `sub`.
            self.parse_yq_arity_leniency_tail()?;
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![path]);
            }
            self.next();
            return Ok(Some(Builtin::SortKeys(Some(Box::new(path)))));
        }
        if self.matches_keyword("ltrimstr") {
            self.reject_unless_jq_extensions("ltrimstr")?;
            let keyword_start = self.pos;
            self.consume_keyword("ltrimstr");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|s| Builtin::Ltrimstr(Box::new(s))));
        }
        if self.matches_keyword("rtrimstr") {
            self.reject_unless_jq_extensions("rtrimstr")?;
            let keyword_start = self.pos;
            self.consume_keyword("rtrimstr");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|s| Builtin::Rtrimstr(Box::new(s))));
        }
        if self.matches_keyword("startswith") {
            self.reject_unless_jq_extensions("startswith")?;
            let keyword_start = self.pos;
            self.consume_keyword("startswith");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|s| Builtin::Startswith(Box::new(s))));
        }
        if self.matches_keyword("endswith") {
            self.reject_unless_jq_extensions("endswith")?;
            let keyword_start = self.pos;
            self.consume_keyword("endswith");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|s| Builtin::Endswith(Box::new(s))));
        }
        // Check splits before split since split is a prefix of splits
        if self.matches_keyword("splits") {
            self.reject_unless_jq_extensions("splits")?;
            let keyword_start = self.pos;
            self.consume_keyword("splits");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`splits` alone is `splits/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let re = self.parse_expr()?;
            self.skip_ws();
            if self.peek() == Some(';') {
                self.next(); // consume ';'
                self.skip_ws();
                let flags = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![re, flags]);
                }
                self.next();
                return Ok(Some(Builtin::SplitsFlags(Box::new(re), Box::new(flags))));
            }
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![re]);
            }
            self.next();
            return Ok(Some(Builtin::Splits(Box::new(re))));
        }
        if self.matches_keyword("split") {
            let keyword_start = self.pos;
            self.consume_keyword("split");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`split` alone is `split/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let s = self.parse_expr()?;
            self.skip_ws();
            if self.peek() == Some(';') {
                self.next(); // consume ';'
                self.skip_ws();
                let flags = self.parse_expr()?;
                self.skip_ws();
                // yq mode accepts (and ignores) any further `; expr`
                // arguments at arity 3+ -- confirmed live against yq
                // v4.53.3: `split("x"; "y"; "z")` parses and behaves
                // identically to arity 2 (#1439). See
                // `parse_yq_arity_leniency_tail`'s own doc comment for why
                // this is shared with `sub` below rather than a second
                // hand-copied loop.
                self.parse_yq_arity_leniency_tail()?;
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![s, flags]);
                }
                self.next();
                return Ok(Some(Builtin::SplitRegex(Box::new(s), Box::new(flags))));
            }
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![s]);
            }
            self.next();
            return Ok(Some(Builtin::Split(Box::new(s))));
        }
        // match function - regex matching
        if self.matches_keyword("match") {
            let keyword_start = self.pos;
            self.consume_keyword("match");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`match` alone is `match/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let re = self.parse_expr()?;
            self.skip_ws();
            if self.peek() == Some(';') {
                self.next(); // consume ';'
                self.skip_ws();
                let flags = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![re, flags]);
                }
                self.next();
                return Ok(Some(Builtin::MatchFlags(Box::new(re), Box::new(flags))));
            }
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![re]);
            }
            self.next();
            return Ok(Some(Builtin::Match(Box::new(re))));
        }
        // capture function - named capture groups
        if self.matches_keyword("capture") {
            let keyword_start = self.pos;
            self.consume_keyword("capture");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`capture` alone is `capture/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let re = self.parse_expr()?;
            self.skip_ws();
            if self.peek() == Some(';') {
                self.next(); // consume ';'
                self.skip_ws();
                let flags = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![re, flags]);
                }
                self.next();
                return Ok(Some(Builtin::CaptureFlags(Box::new(re), Box::new(flags))));
            }
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![re]);
            }
            self.next();
            return Ok(Some(Builtin::Capture(Box::new(re))));
        }
        // sub function - replace first match
        if self.matches_keyword("sub") {
            let keyword_start = self.pos;
            self.consume_keyword("sub");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`sub` alone is `sub/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let re = self.parse_expr()?;
            self.skip_ws();
            let re = if self.peek() == Some(')') {
                // #6769: the comma spelling, `sub("a", "b")`.
                match self.split_yq_comma_arguments("sub", re) {
                    Ok((re, replacement)) => {
                        self.next();
                        return Ok(Some(Builtin::Sub(Box::new(re), Box::new(replacement))));
                    }
                    Err(re) => re,
                }
            } else {
                re
            };
            if self.peek() != Some(';') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ';', vec![re]);
            }
            self.next();
            self.skip_ws();
            let replacement = self.parse_expr()?;
            self.skip_ws();
            if self.peek() == Some(';') {
                self.next(); // consume ';'
                self.skip_ws();
                let flags = self.parse_expr()?;
                self.skip_ws();
                // yq mode accepts (and ignores) any further `; expr`
                // arguments -- confirmed live against yq v4.53.3: arity 4+
                // parses and behaves identically to arity 3 (#1122), unlike
                // jq, where `sub/4` is a hard "not defined" compile error.
                // See `parse_yq_arity_leniency_tail`'s own doc comment for
                // why this is shared with `split` above rather than a
                // second hand-copied loop (#1439 review).
                self.parse_yq_arity_leniency_tail()?;
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(
                        keyword_start,
                        ')',
                        vec![re, replacement, flags],
                    );
                }
                self.next();
                return Ok(Some(Builtin::SubFlags(
                    Box::new(re),
                    Box::new(replacement),
                    Box::new(flags),
                )));
            }
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(
                    keyword_start,
                    ')',
                    vec![re, replacement],
                );
            }
            self.next();
            return Ok(Some(Builtin::Sub(Box::new(re), Box::new(replacement))));
        }
        // gsub function - replace all matches
        if self.matches_keyword("gsub") {
            self.reject_unless_jq_extensions("gsub")?;
            let keyword_start = self.pos;
            self.consume_keyword("gsub");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`gsub` alone is `gsub/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let re = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(';') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ';', vec![re]);
            }
            self.next();
            self.skip_ws();
            let replacement = self.parse_expr()?;
            self.skip_ws();
            if self.peek() == Some(';') {
                self.next(); // consume ';'
                self.skip_ws();
                let flags = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(
                        keyword_start,
                        ')',
                        vec![re, replacement, flags],
                    );
                }
                self.next();
                return Ok(Some(Builtin::GsubFlags(
                    Box::new(re),
                    Box::new(replacement),
                    Box::new(flags),
                )));
            }
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(
                    keyword_start,
                    ')',
                    vec![re, replacement],
                );
            }
            self.next();
            return Ok(Some(Builtin::Gsub(Box::new(re), Box::new(replacement))));
        }
        // scan function - find all matches
        if self.matches_keyword("scan") {
            self.reject_unless_jq_extensions("scan")?;
            let keyword_start = self.pos;
            self.consume_keyword("scan");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`scan` alone is `scan/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let re = self.parse_expr()?;
            self.skip_ws();
            if self.peek() == Some(';') {
                self.next(); // consume ';'
                self.skip_ws();
                let flags = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![re, flags]);
                }
                self.next();
                return Ok(Some(Builtin::ScanFlags(Box::new(re), Box::new(flags))));
            }
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![re]);
            }
            self.next();
            return Ok(Some(Builtin::Scan(Box::new(re))));
        }
        if self.matches_keyword("join") {
            let keyword_start = self.pos;
            self.consume_keyword("join");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|s| Builtin::Join(Box::new(s))));
        }
        if self.matches_keyword("contains") {
            let keyword_start = self.pos;
            self.consume_keyword("contains");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|b| Builtin::Contains(Box::new(b))));
        }
        if self.matches_keyword("inside") {
            self.reject_unless_jq_extensions("inside")?;
            let keyword_start = self.pos;
            self.consume_keyword("inside");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|b| Builtin::Inside(Box::new(b))));
        }

        // Phase 5: Array Functions
        // Note: first, last are handled in parse_primary before try_parse_builtin
        // to support both first/last (no args) and first(expr)/last(expr)
        // Note: nth is handled in Phase 13 section to support both nth(n) and nth(n; expr)
        if self.matches_keyword("reverse") {
            self.consume_keyword("reverse");
            return Ok(Some(Builtin::Reverse));
        }
        // Check flatten with depth before plain flatten
        if self.matches_keyword("flatten") {
            let keyword_start = self.pos;
            self.consume_keyword("flatten");
            let name_end = self.pos;
            if self.opens_argument() {
                if self.mode == ParserMode::Yq && !self.jq_extensions {
                    self.check_yq_literal_argument(name_end, false)?;
                }
                self.next();
                self.skip_ws();
                let depth = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![depth]);
                }
                self.next();
                return Ok(Some(Builtin::FlattenDepth(Box::new(depth))));
            }
            return Ok(Some(Builtin::Flatten));
        }
        if self.matches_keyword("group_by") {
            let keyword_start = self.pos;
            self.consume_keyword("group_by");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|f| Builtin::GroupBy(Box::new(f))));
        }
        // Check unique_by before unique
        if self.matches_keyword("unique_by") {
            let keyword_start = self.pos;
            self.consume_keyword("unique_by");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|f| Builtin::UniqueBy(Box::new(f))));
        }
        if self.matches_keyword("unique") {
            self.consume_keyword("unique");
            return Ok(Some(Builtin::Unique));
        }
        // Check sort_by before sort
        if self.matches_keyword("sort_by") {
            let keyword_start = self.pos;
            self.consume_keyword("sort_by");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|f| Builtin::SortBy(Box::new(f))));
        }
        if self.matches_keyword("sort") {
            self.consume_keyword("sort");
            return Ok(Some(Builtin::Sort));
        }

        // Phase 5: Object Functions
        if self.matches_keyword("to_entries") {
            self.consume_keyword("to_entries");
            return Ok(Some(Builtin::ToEntries));
        }
        if self.matches_keyword("from_entries") {
            self.consume_keyword("from_entries");
            return Ok(Some(Builtin::FromEntries));
        }
        if self.matches_keyword("with_entries") {
            let keyword_start = self.pos;
            self.consume_keyword("with_entries");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|f| Builtin::WithEntries(Box::new(f))));
        }

        // Phase 6: Type Conversions
        if self.matches_keyword("tostring") {
            self.consume_keyword("tostring");
            return Ok(Some(Builtin::ToString));
        }
        // #4213: yq's `to_string` is `tostring` for a scalar. Not a jq name, so a jq-mode
        // program may define it.
        if self.mode == ParserMode::Yq && self.matches_keyword("to_string") {
            self.consume_keyword("to_string");
            return Ok(Some(Builtin::ToString));
        }
        if self.matches_keyword("tonumber") {
            self.consume_keyword("tonumber");
            return Ok(Some(Builtin::ToNumber));
        }
        // #4206: yq's own spellings. `to_number` is `tonumber` (yq words its error differently);
        // `from_json` and `from_yaml` both decode YAML, JSON being a subset. Not jq names, so a
        // jq-mode program may define them.
        // #10175: yq's `fromjson` is the same operator as `from_json`.
        if self.mode == ParserMode::Yq {
            if self.matches_keyword("to_number") {
                self.consume_keyword("to_number");
                return Ok(Some(Builtin::ToNumber));
            }
            if self.matches_keyword("from_json") {
                self.consume_keyword("from_json");
                return Ok(Some(Builtin::FromYaml));
            }
            if self.matches_keyword("fromjson") {
                self.consume_keyword("fromjson");
                return Ok(Some(Builtin::FromYaml));
            }
            if self.matches_keyword("from_yaml") {
                self.consume_keyword("from_yaml");
                return Ok(Some(Builtin::FromYaml));
            }
            // #5456: yq also spells it `fromyaml`.
            if self.matches_keyword("fromyaml") {
                self.consume_keyword("fromyaml");
                return Ok(Some(Builtin::FromYaml));
            }
            // #4872: `envsubst`, with the `nu`/`ne`/`ff` flags as bare words.
            if self.matches_keyword("envsubst") {
                self.consume_keyword("envsubst");
                self.skip_ws();
                let mut flags = super::envsubst::EnvsubstFlags::default();
                if self.peek() == Some('(') {
                    self.next();
                    loop {
                        self.skip_ws();
                        if self.peek() == Some(')') {
                            self.next();
                            break;
                        }
                        let start = self.pos;
                        let word = self.parse_ident()?;
                        match word.as_str() {
                            "nu" => flags.no_unset = true,
                            "ne" => flags.no_empty = true,
                            "ff" => flags.fail_fast = true,
                            _ => {
                                return Err(ParseError::new(
                                    format!("envsubst takes the flags nu, ne and ff, not {word}"),
                                    start,
                                ))
                            }
                        }
                        self.skip_ws();
                        if self.peek() == Some(',') {
                            self.next();
                        }
                    }
                }
                return Ok(Some(Builtin::Envsubst(flags)));
            }
        }
        if self.matches_keyword("tojson") {
            self.consume_keyword("tojson");
            return Ok(Some(Builtin::ToJson));
        }
        if self.matches_keyword("fromjson") {
            self.consume_keyword("fromjson");
            return Ok(Some(Builtin::FromJson));
        }

        // Phase 6: Additional String Functions
        if self.matches_keyword("explode") {
            let keyword_start = self.pos;
            self.consume_keyword("explode");
            // yq's `explode(f)` is parsed before this; it refuses jq's bare string builtin (#9061).
            self.reject_unless_jq_extensions_at("bare explode", keyword_start)?;
            return Ok(Some(Builtin::Explode));
        }
        if self.matches_keyword("implode") {
            self.reject_unless_jq_extensions("implode")?;
            self.consume_keyword("implode");
            return Ok(Some(Builtin::Implode));
        }
        if self.matches_keyword("test") {
            let keyword_start = self.pos;
            self.consume_keyword("test");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`test` alone is `test/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let re = self.parse_expr()?;
            self.skip_ws();
            if self.peek() == Some(';') {
                self.next(); // consume ';'
                self.skip_ws();
                let flags = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![re, flags]);
                }
                self.next();
                return Ok(Some(Builtin::TestFlags(Box::new(re), Box::new(flags))));
            }
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![re]);
            }
            self.next();
            return Ok(Some(Builtin::Test(Box::new(re))));
        }
        if self.matches_keyword("indices") {
            self.reject_unless_jq_extensions("indices")?;
            let keyword_start = self.pos;
            self.consume_keyword("indices");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|s| Builtin::Indices(Box::new(s))));
        }
        // Check index before rindex since rindex contains "index"
        if self.matches_keyword("rindex") {
            self.reject_unless_jq_extensions("rindex")?;
            let keyword_start = self.pos;
            self.consume_keyword("rindex");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|s| Builtin::Rindex(Box::new(s))));
        }
        if self.matches_keyword("index") {
            self.reject_unless_jq_extensions("index")?;
            let keyword_start = self.pos;
            self.consume_keyword("index");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|s| Builtin::Index(Box::new(s))));
        }
        // INDEX(idx_expr) - build an object keyed by idx_expr from `.[]`
        // INDEX(stream; idx_expr) - build an object keyed by idx_expr from stream
        if self.matches_keyword("INDEX") {
            self.reject_unless_jq_extensions("INDEX")?;
            let keyword_start = self.pos;
            self.consume_keyword("INDEX");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`INDEX` alone is `INDEX/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let first = self.parse_expr()?;
            self.skip_ws();
            if self.peek() == Some(';') {
                self.next();
                self.skip_ws();
                let idx_expr = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(
                        keyword_start,
                        ')',
                        vec![first, idx_expr],
                    );
                }
                self.next();
                return Ok(Some(Builtin::UpperIndexStream(
                    Box::new(first),
                    Box::new(idx_expr),
                )));
            }
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![first]);
            }
            self.next();
            return Ok(Some(Builtin::UpperIndex(Box::new(first))));
        }
        if self.matches_keyword("tojsonstream") {
            self.reject_unless_jq_extensions("tojsonstream")?;
            self.consume_keyword("tojsonstream");
            return Ok(Some(Builtin::ToJsonStream));
        }
        if self.matches_keyword("fromjsonstream") {
            self.reject_unless_jq_extensions("fromjsonstream")?;
            self.consume_keyword("fromjsonstream");
            return Ok(Some(Builtin::FromJsonStream));
        }
        if self.matches_keyword("tostream") {
            self.reject_unless_jq_extensions("tostream")?;
            self.consume_keyword("tostream");
            return Ok(Some(Builtin::ToStream));
        }
        if self.matches_keyword("fromstream") {
            self.reject_unless_jq_extensions("fromstream")?;
            let keyword_start = self.pos;
            self.consume_keyword("fromstream");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|f| Builtin::FromStream(Box::new(f))));
        }
        if self.matches_keyword("truncate_stream") {
            self.reject_unless_jq_extensions("truncate_stream")?;
            let keyword_start = self.pos;
            self.consume_keyword("truncate_stream");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|f| Builtin::TruncateStream(Box::new(f))));
        }
        if self.matches_keyword("getpath") {
            self.reject_unless_jq_extensions("getpath")?;
            let keyword_start = self.pos;
            self.consume_keyword("getpath");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|path| Builtin::GetPath(Box::new(path))));
        }

        // Phase 8: Advanced Control Flow Builtins
        // recurse, recurse(f), recurse(f; cond)
        if self.matches_keyword("recurse") {
            self.reject_unless_jq_extensions("recurse")?;
            let keyword_start = self.pos;
            self.consume_keyword("recurse");
            self.skip_ws();
            if self.peek() == Some('(') {
                self.next();
                self.skip_ws();
                let f = self.parse_expr()?;
                self.skip_ws();
                if self.peek() == Some(';') {
                    self.next();
                    self.skip_ws();
                    let cond = self.parse_expr()?;
                    self.skip_ws();
                    if self.peek() != Some(')') {
                        return self.builtin_wrong_arity_or_expect(
                            keyword_start,
                            ')',
                            vec![f, cond],
                        );
                    }
                    self.next();
                    return Ok(Some(Builtin::RecurseCond(Box::new(f), Box::new(cond))));
                }
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![f]);
                }
                self.next();
                return Ok(Some(Builtin::RecurseF(Box::new(f))));
            }
            return Ok(Some(Builtin::Recurse));
        }

        // walk(f)
        if self.matches_keyword("walk") {
            self.reject_unless_jq_extensions("walk")?;
            let keyword_start = self.pos;
            self.consume_keyword("walk");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|f| Builtin::Walk(Box::new(f))));
        }

        // isvalid(expr)
        if self.matches_keyword("isvalid") {
            self.reject_unless_jq_extensions("isvalid")?;
            let keyword_start = self.pos;
            self.consume_keyword("isvalid");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|expr| Builtin::IsValid(Box::new(expr))));
        }

        // Phase 10: Path Expressions
        // path(expr) - return the path to values selected by expr
        // path (no-arg, yq) - return the current traversal path
        if self.matches_keyword("path") {
            let keyword_start = self.pos;
            self.consume_keyword("path");
            if self.opens_argument() {
                // path(expr) - jq style; real yq's `path` is nullary, so this
                // form is jq-only surface in yq mode (#2430). The gate/no-gate
                // split can only be told apart by looking past the keyword,
                // so report it at the keyword's own start rather than here.
                self.reject_unless_jq_extensions_at("path(f)", keyword_start)?;
                self.next();
                self.skip_ws();
                self.in_path_arg += 1;
                let parsed = self.parse_expr();
                self.in_path_arg -= 1;
                let expr = parsed?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![expr]);
                }
                self.next();
                return Ok(Some(Builtin::Path(Box::new(expr))));
            }
            // path (no-arg) - yq style
            return Ok(Some(Builtin::PathNoArg));
        }
        // parent (no-arg, yq) - return the parent node
        // parent(n) (yq) - return the nth parent node
        if self.matches_keyword("parent") {
            let keyword_start = self.pos;
            self.consume_keyword("parent");
            let name_end = self.pos;
            if self.opens_argument() {
                // parent(n) - nth parent
                if self.mode == ParserMode::Yq && !self.jq_extensions {
                    self.check_yq_literal_argument(name_end, true)?;
                }
                self.next();
                self.skip_ws();
                let n = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![n]);
                }
                self.next();
                return Ok(Some(Builtin::ParentN(Box::new(n))));
            }
            // parent (no-arg) - immediate parent
            return Ok(Some(Builtin::Parent));
        }
        // leaf_paths - must check before paths
        if self.matches_keyword("leaf_paths") {
            self.reject_unless_jq_extensions("leaf_paths")?;
            self.consume_keyword("leaf_paths");
            return Ok(Some(Builtin::LeafPaths));
        }
        // paths or paths(filter)
        if self.matches_keyword("paths") {
            self.reject_unless_jq_extensions("paths")?;
            let keyword_start = self.pos;
            self.consume_keyword("paths");
            self.skip_ws();
            if self.peek() == Some('(') {
                self.next();
                self.skip_ws();
                let filter = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![filter]);
                }
                self.next();
                return Ok(Some(Builtin::PathsFilter(Box::new(filter))));
            }
            return Ok(Some(Builtin::Paths));
        }
        // setpath(path; value)
        if self.matches_keyword("setpath") {
            let keyword_start = self.pos;
            self.consume_keyword("setpath");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`setpath` alone is `setpath/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let path = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(';') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ';', vec![path]);
            }
            self.next();
            self.skip_ws();
            let value = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![path, value]);
            }
            self.next();
            return Ok(Some(Builtin::SetPath(Box::new(path), Box::new(value))));
        }
        // delpaths(paths)
        if self.matches_keyword("delpaths") {
            let keyword_start = self.pos;
            self.consume_keyword("delpaths");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|paths| Builtin::DelPaths(Box::new(paths))));
        }
        // del(path) - delete value at path
        if self.matches_keyword("del") {
            let keyword_start = self.pos;
            self.consume_keyword("del");
            let outer = self.keep_bracket_keys;
            self.keep_bracket_keys = self.mode == ParserMode::Yq;
            let mut arg = self.parse_required_single_arg(keyword_start);
            let yq = self.mode == ParserMode::Yq;
            // A user's `def del` reads its argument back off the builtin (#2036), so its call
            // keeps the suffix and the operators outside.
            if yq && !self.shadowable_defs.contains("del") {
                if let Ok(Some(path)) = arg {
                    arg = self.parse_yq_del_rest(path).map(Some);
                }
            }
            self.keep_bracket_keys = outer;
            // #5460: a `del()` argument is a path, so a key kept as computed after a `+`/`*`
            // head reads as the path step it was before it was kept.
            return Ok(arg?.map(|path| {
                Builtin::Del(Box::new(if yq {
                    Self::fold_sum_or_merge_key(path, false)
                } else {
                    path
                }))
            }));
        }

        // Phase 10: Math Functions
        if self.matches_keyword("floor") {
            self.reject_unless_jq_extensions("floor")?;
            self.consume_keyword("floor");
            return Ok(Some(Builtin::Floor));
        }
        if self.matches_keyword("ceil") {
            self.reject_unless_jq_extensions("ceil")?;
            self.consume_keyword("ceil");
            return Ok(Some(Builtin::Ceil));
        }
        if self.matches_keyword("round") {
            self.reject_unless_jq_extensions("round")?;
            self.consume_keyword("round");
            return Ok(Some(Builtin::Round));
        }
        if self.matches_keyword("sqrt") {
            self.reject_unless_jq_extensions("sqrt")?;
            self.consume_keyword("sqrt");
            return Ok(Some(Builtin::Sqrt));
        }
        if self.matches_keyword("fabs") {
            self.reject_unless_jq_extensions("fabs")?;
            self.consume_keyword("fabs");
            return Ok(Some(Builtin::Fabs));
        }
        // Logarithmic - check log10 and log2 before log
        if self.matches_keyword("log10") {
            self.reject_unless_jq_extensions("log10")?;
            self.consume_keyword("log10");
            return Ok(Some(Builtin::Log10));
        }
        if self.matches_keyword("log2") {
            self.reject_unless_jq_extensions("log2")?;
            self.consume_keyword("log2");
            return Ok(Some(Builtin::Log2));
        }
        if self.matches_keyword("log") {
            self.reject_unless_jq_extensions("log")?;
            self.consume_keyword("log");
            return Ok(Some(Builtin::Log));
        }
        // Exponential - check exp10 and exp2 before exp
        if self.matches_keyword("exp10") {
            self.reject_unless_jq_extensions("exp10")?;
            self.consume_keyword("exp10");
            return Ok(Some(Builtin::Exp10));
        }
        if self.matches_keyword("exp2") {
            self.reject_unless_jq_extensions("exp2")?;
            self.consume_keyword("exp2");
            return Ok(Some(Builtin::Exp2));
        }
        if self.matches_keyword("exp") {
            self.reject_unless_jq_extensions("exp")?;
            self.consume_keyword("exp");
            return Ok(Some(Builtin::Exp));
        }
        // pow(base; exp)
        if self.matches_keyword("pow") {
            self.reject_unless_jq_extensions("pow")?;
            let keyword_start = self.pos;
            self.consume_keyword("pow");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`pow` alone is `pow/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let base = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(';') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ';', vec![base]);
            }
            self.next();
            self.skip_ws();
            let exp = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![base, exp]);
            }
            self.next();
            return Ok(Some(Builtin::Pow(Box::new(base), Box::new(exp))));
        }
        // Trigonometric functions - check longer names first
        if self.matches_keyword("sinh") {
            self.reject_unless_jq_extensions("sinh")?;
            self.consume_keyword("sinh");
            return Ok(Some(Builtin::Sinh));
        }
        if self.matches_keyword("cosh") {
            self.reject_unless_jq_extensions("cosh")?;
            self.consume_keyword("cosh");
            return Ok(Some(Builtin::Cosh));
        }
        if self.matches_keyword("tanh") {
            self.reject_unless_jq_extensions("tanh")?;
            self.consume_keyword("tanh");
            return Ok(Some(Builtin::Tanh));
        }
        if self.matches_keyword("asinh") {
            self.reject_unless_jq_extensions("asinh")?;
            self.consume_keyword("asinh");
            return Ok(Some(Builtin::Asinh));
        }
        if self.matches_keyword("acosh") {
            self.reject_unless_jq_extensions("acosh")?;
            self.consume_keyword("acosh");
            return Ok(Some(Builtin::Acosh));
        }
        if self.matches_keyword("atanh") {
            self.reject_unless_jq_extensions("atanh")?;
            self.consume_keyword("atanh");
            return Ok(Some(Builtin::Atanh));
        }
        if let Some(libm) = self.try_parse_libm_builtin()? {
            return Ok(Some(libm));
        }
        // atan2(y; x) - must check before atan
        if self.matches_keyword("atan2") {
            self.reject_unless_jq_extensions("atan2")?;
            let keyword_start = self.pos;
            self.consume_keyword("atan2");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`atan2` alone is `atan2/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let y = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(';') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ';', vec![y]);
            }
            self.next();
            self.skip_ws();
            let x = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![y, x]);
            }
            self.next();
            return Ok(Some(Builtin::Atan2(Box::new(y), Box::new(x))));
        }
        if self.matches_keyword("asin") {
            self.reject_unless_jq_extensions("asin")?;
            self.consume_keyword("asin");
            return Ok(Some(Builtin::Asin));
        }
        if self.matches_keyword("acos") {
            self.reject_unless_jq_extensions("acos")?;
            self.consume_keyword("acos");
            return Ok(Some(Builtin::Acos));
        }
        if self.matches_keyword("atan") {
            self.reject_unless_jq_extensions("atan")?;
            self.consume_keyword("atan");
            return Ok(Some(Builtin::Atan));
        }
        if self.matches_keyword("sin") {
            self.reject_unless_jq_extensions("sin")?;
            self.consume_keyword("sin");
            return Ok(Some(Builtin::Sin));
        }
        if self.matches_keyword("cos") {
            self.reject_unless_jq_extensions("cos")?;
            self.consume_keyword("cos");
            return Ok(Some(Builtin::Cos));
        }
        if self.matches_keyword("tan") {
            self.reject_unless_jq_extensions("tan")?;
            self.consume_keyword("tan");
            return Ok(Some(Builtin::Tan));
        }

        // Phase 10: Number Classification & Constants
        // Check isinfinite, isnan, isnormal, isfinite before infinite, nan
        if self.matches_keyword("isinfinite") {
            self.reject_unless_jq_extensions("isinfinite")?;
            self.consume_keyword("isinfinite");
            return Ok(Some(Builtin::IsInfinite));
        }
        if self.matches_keyword("isnan") {
            self.reject_unless_jq_extensions("isnan")?;
            self.consume_keyword("isnan");
            return Ok(Some(Builtin::IsNan));
        }
        if self.matches_keyword("isnormal") {
            self.reject_unless_jq_extensions("isnormal")?;
            self.consume_keyword("isnormal");
            return Ok(Some(Builtin::IsNormal));
        }
        if self.matches_keyword("isfinite") {
            self.reject_unless_jq_extensions("isfinite")?;
            self.consume_keyword("isfinite");
            return Ok(Some(Builtin::IsFinite));
        }
        if self.matches_keyword("infinite") {
            self.reject_unless_jq_extensions("infinite")?;
            self.consume_keyword("infinite");
            return Ok(Some(Builtin::Infinite));
        }
        if self.matches_keyword("nan") {
            self.reject_unless_jq_extensions("nan")?;
            self.consume_keyword("nan");
            return Ok(Some(Builtin::Nan));
        }

        // Phase 10: Debug
        if self.matches_keyword("debug") {
            self.reject_unless_jq_extensions("debug")?;
            let keyword_start = self.pos;
            self.consume_keyword("debug");
            self.skip_ws();
            if self.peek() == Some('(') {
                self.next();
                self.skip_ws();
                let msg = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![msg]);
                }
                self.next();
                return Ok(Some(Builtin::DebugMsg(Box::new(msg))));
            }
            return Ok(Some(Builtin::Debug));
        }

        // Phase 10: Environment
        // $ENV - the full environment object - handled via Var("ENV") after $ is parsed
        // env(VAR) - get specific environment variable (yq syntax)
        // env.VAR or env (as builtin)
        if self.matches_keyword("env") {
            let keyword_start = self.pos;
            self.consume_keyword("env");
            self.skip_ws();
            // Check for env(VAR) syntax - yq style
            if self.peek() == Some('(') {
                self.next(); // consume '('
                if self.mode == ParserMode::Yq {
                    return Ok(Some(Builtin::EnvObject(self.parse_yq_env_name()?)));
                }
                self.skip_ws();
                // Parse identifier (unquoted variable name). Real jq's own
                // `env` builtin is arity-0 only, so `env(<anything>)` --
                // this repo's own `env(VAR)` extension syntax given a
                // non-identifier argument, or more than one argument -- is
                // always "env/N is not defined" there, not a raw parse
                // error (#2237). jq mode rewinds to let #1473/#2037's
                // resolver report that, mirroring
                // `Self::parse_required_single_arg`'s identical strategy;
                // yq mode keeps the original raw error unchanged (same
                // rationale as `Self::zero_arity_or_wrong_arity_call`'s own
                // carve-out).
                //
                // Review: an empty `env()` must NOT rewind -- unlike
                // `env(1)`, it has no argument at all to disambiguate from
                // real jq's own `f()` syntax error (`def f: 1; f()` is a
                // syntax error there too, not `f/0 is not defined`; see
                // `Self::zero_arity_or_wrong_arity_call`'s own identical
                // `()`-exclusion doc comment). Without this guard,
                // `parse_ident()` on an immediate `)` failed exactly like a
                // non-identifier argument would, and the rewind turned
                // `env()` into a *successful* parse of `FuncCall{name:
                // "env", args: []}` -- changing a jq 1.7.1 compile-time
                // syntax error (exit 3) into succinctly's own runtime
                // "undefined function" error (exit 5), confirmed live.
                if self.peek() == Some(')') {
                    return self.parse_ident().map(|_| unreachable!());
                }
                let var_name = match self.parse_ident() {
                    Ok(name) => name,
                    Err(e) => {
                        if self.mode == ParserMode::Jq {
                            self.pos = keyword_start;
                            return Ok(None);
                        }
                        return Err(e);
                    }
                };
                self.skip_ws();
                // #2391: expect_or_none -- same shared checkpoint
                // `parse_required_single_arg` uses.
                if let Err(early) = self.expect_or_none(')', keyword_start) {
                    return early;
                }
                self.next();
                return Ok(Some(Builtin::EnvObject(var_name)));
            }
            // yq has `env(NAME)` but no bare `env`: its lexer rejects the call-free form (#5444).
            self.reject_unless_jq_extensions_at("bare env", keyword_start)?;
            return Ok(Some(Builtin::Env));
        }

        // strenv(VAR) - get environment variable as string (yq specific)
        if self.matches_keyword("strenv") {
            let keyword_start = self.pos;
            self.consume_keyword("strenv");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`strenv` alone is `strenv/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            if self.mode == ParserMode::Yq {
                return Ok(Some(Builtin::StrEnv(self.parse_yq_env_name()?)));
            }
            self.skip_ws();
            // #2807: `strenv`'s argument is a bare identifier, not an
            // `Expr`, so there is nothing to hand
            // `builtin_wrong_arity_or_expect` at either checkpoint --
            // rewind instead and let the generic fallback re-parse the
            // call. That covers both an argument that is not an identifier
            // at all (`strenv(1)`) and a second one (`strenv(a;b)`), which
            // jq 1.7.1 reports as `strenv/1 is not defined` and
            // `strenv/2 is not defined`. yq mode keeps the raw parse error,
            // as everywhere else in this family -- `strenv` is a real yq
            // builtin there, and real yq's own leniency for these shapes
            // (both answer `""` in v4.53.3) is a separate, pre-existing
            // divergence -- closed in yq mode by #7070, which reads the raw text up to `)`.
            //
            // **Empty parens are excluded** (review): a rewind hands
            // `strenv()` to `parse_func_call_or_error`, which reads it as a
            // legitimate arity-0 call, so `def strenv: 1; strenv()` would
            // answer `1` where jq 1.7.1 -- and every other builtin here --
            // rejects empty parens as a syntax error. That is exactly the
            // guard [`Self::retry_shadow_candidate_as_generic_call`] applies
            // with `peek_after_keyword_at_is_empty_parens` before its own
            // reparse; this rewind bypasses that function, so it repeats the
            // check itself rather than inheriting it.
            let empty_parens = self.peek_after_keyword_at_is_empty_parens(keyword_start);
            let Ok(var_name) = self.parse_ident() else {
                if self.mode == ParserMode::Jq && !empty_parens {
                    self.pos = keyword_start;
                    return Ok(None);
                }
                return self.parse_ident().map(|_| unreachable!());
            };
            self.skip_ws();
            if let Err(early) = self.expect_or_none(')', keyword_start) {
                return early;
            }
            self.next();
            return Ok(Some(Builtin::StrEnv(var_name)));
        }

        // Phase 10: String functions
        // Check ltrim and rtrim before trim
        if self.matches_keyword("ltrim") {
            self.reject_unless_jq_extensions("ltrim")?;
            self.consume_keyword("ltrim");
            return Ok(Some(Builtin::Ltrim));
        }
        if self.matches_keyword("rtrim") {
            self.reject_unless_jq_extensions("rtrim")?;
            self.consume_keyword("rtrim");
            return Ok(Some(Builtin::Rtrim));
        }
        if self.matches_keyword("trim") {
            self.consume_keyword("trim");
            return Ok(Some(Builtin::Trim));
        }

        // Phase 10: Array functions
        if self.matches_keyword("transpose") {
            self.reject_unless_jq_extensions("transpose")?;
            self.consume_keyword("transpose");
            return Ok(Some(Builtin::Transpose));
        }
        if self.matches_keyword("bsearch") {
            self.reject_unless_jq_extensions("bsearch")?;
            let keyword_start = self.pos;
            self.consume_keyword("bsearch");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|x| Builtin::BSearch(Box::new(x))));
        }

        // Phase 10: Object functions
        // modulemeta - real jq's builtin is arity 0 (takes the module name
        // via `.`, not a paren'd argument); succinctly previously required
        // `modulemeta(...)` here, inverted from jq's actual grammar (#2035).
        if self.matches_keyword("modulemeta") {
            self.reject_unless_jq_extensions("modulemeta")?;
            self.consume_keyword("modulemeta");
            return Ok(Some(Builtin::ModuleMeta));
        }

        // jq: pick(pathexps); yq: pick(keys). The evaluator chooses by mode.
        if self.matches_keyword("pick") {
            let keyword_start = self.pos;
            self.consume_keyword("pick");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|keys| Builtin::Pick(Box::new(keys))));
        }

        // omit(keys) - yq: remove specified keys from object/indices from array
        if self.matches_keyword("omit") {
            let keyword_start = self.pos;
            self.consume_keyword("omit");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|keys| Builtin::Omit(Box::new(keys))));
        }

        // tag - yq: return YAML type tag (!!str, !!int, !!map, etc.)
        if self.matches_keyword("tag") {
            self.consume_keyword("tag");
            return Ok(Some(Builtin::Tag));
        }

        // anchor - yq: return anchor name if present
        if self.matches_keyword("anchor") {
            self.consume_keyword("anchor");
            return Ok(Some(Builtin::Anchor));
        }

        // alias - yq: the node's `Value`: an alias node's anchor name, a scalar's text (#5483).
        // yq mode only, unlike `anchor` above (jq mode accepts that one as an older extension):
        // jq has no `alias`, and `alias/0 is not defined` is the right answer there.
        if self.mode == ParserMode::Yq && self.matches_keyword("alias") {
            self.consume_keyword("alias");
            return Ok(Some(Builtin::Alias));
        }

        // style - yq: return scalar/collection style
        if self.matches_keyword("style") {
            self.consume_keyword("style");
            return Ok(Some(Builtin::Style));
        }

        // kind - yq: return node kind (scalar, seq, map)
        if self.matches_keyword("kind") {
            self.consume_keyword("kind");
            return Ok(Some(Builtin::Kind));
        }

        // key - yq: return current key when iterating
        if self.matches_keyword("key") {
            self.consume_keyword("key");
            return Ok(Some(Builtin::Key));
        }

        // line - yq: return 1-based line number
        if self.matches_keyword("line") {
            self.consume_keyword("line");
            return Ok(Some(Builtin::Line));
        }

        // column - yq: return 1-based column number
        if self.matches_keyword("column") {
            self.consume_keyword("column");
            return Ok(Some(Builtin::Column));
        }

        // line_comment - yq: return trailing same-line comment text, or "" (#710)
        if self.matches_keyword("line_comment") {
            self.consume_keyword("line_comment");
            return Ok(Some(Builtin::LineComment));
        }

        // head_comment / foot_comment - yq: standalone comment lines above /
        // below this node, or "" (#798). Ungated, exactly like
        // `line_comment` above: neither is `ParserMode::Yq`-only nor behind
        // `--jq-extensions`, so both parse in jq mode too and simply answer
        // "" there, JSON having no comments.
        if self.matches_keyword("head_comment") {
            self.consume_keyword("head_comment");
            return Ok(Some(Builtin::HeadComment));
        }
        if self.matches_keyword("foot_comment") {
            self.consume_keyword("foot_comment");
            return Ok(Some(Builtin::FootComment));
        }

        // document_index / di - yq: return 0-indexed document position in multi-doc stream
        if self.matches_keyword("document_index") {
            self.consume_keyword("document_index");
            return Ok(Some(Builtin::DocumentIndex));
        }
        if self.matches_keyword("di") {
            self.consume_keyword("di");
            return Ok(Some(Builtin::DocumentIndex));
        }

        // file_index / fileIndex / fi - succinctly extension (#715): return
        // 0-indexed origin file position within an `--eval-all` combined
        // evaluation. `fileIndex` (camelCase) is real yq's own spelling;
        // `file_index` mirrors this codebase's `document_index` convention.
        if self.matches_keyword("file_index") {
            self.consume_keyword("file_index");
            return Ok(Some(Builtin::FileIndex));
        }
        if self.matches_keyword("fileIndex") {
            self.consume_keyword("fileIndex");
            return Ok(Some(Builtin::FileIndex));
        }
        if self.matches_keyword("fi") {
            self.consume_keyword("fi");
            return Ok(Some(Builtin::FileIndex));
        }

        // filename - yq (#2648): the origin file's name. Real jq has no such
        // builtin, so jq mode leaves it an undefined function.
        if self.mode == ParserMode::Yq && self.matches_keyword("filename") {
            self.consume_keyword("filename");
            return Ok(Some(Builtin::Filename));
        }

        // shuffle - yq: randomly shuffle array elements
        if self.matches_keyword("shuffle") {
            self.consume_keyword("shuffle");
            return Ok(Some(Builtin::Shuffle));
        }

        // pivot - yq: transpose arrays/objects
        if self.matches_keyword("pivot") {
            self.consume_keyword("pivot");
            return Ok(Some(Builtin::Pivot));
        }

        // split_doc - yq: mark output as separate YAML documents
        if self.matches_keyword("split_doc") {
            self.consume_keyword("split_doc");
            return Ok(Some(Builtin::SplitDoc));
        }

        // Phase 12: Additional builtins
        if self.matches_keyword("now") {
            self.consume_keyword("now");
            return Ok(Some(Builtin::Now));
        }
        if self.matches_keyword("abs") {
            self.reject_unless_jq_extensions("abs")?;
            self.consume_keyword("abs");
            return Ok(Some(Builtin::Abs));
        }
        if self.matches_keyword("builtins") {
            self.reject_unless_jq_extensions("builtins")?;
            self.consume_keyword("builtins");
            return Ok(Some(Builtin::Builtins));
        }
        if self.matches_keyword("inputs") {
            self.reject_in_yq_mode("inputs")?;
            self.consume_keyword("inputs");
            return Ok(Some(Builtin::Inputs));
        }
        // #3046: the CLI-context builtins. None is part of yq's syntax.
        for (name, builtin) in [
            ("input_filename", Builtin::InputFilename),
            ("get_search_list", Builtin::GetSearchList),
            ("get_jq_origin", Builtin::GetJqOrigin),
            ("get_prog_origin", Builtin::GetProgOrigin),
        ] {
            if self.matches_keyword(name) {
                self.reject_unless_jq_extensions(name)?;
                self.consume_keyword(name);
                return Ok(Some(builtin));
            }
        }
        if self.matches_keyword("input_line_number") {
            self.reject_in_yq_mode("input_line_number")?;
            self.consume_keyword("input_line_number");
            return Ok(Some(Builtin::InputLineNumber));
        }
        if self.matches_keyword("input") {
            self.reject_in_yq_mode("input")?;
            self.consume_keyword("input");
            return Ok(Some(Builtin::Input));
        }

        // Phase 13: Iteration control
        //
        // #2390: `limit`/`first`/`last` are each intercepted earlier, in
        // `parse_primary_inner` (via `parse_limit_expr`/`parse_first_expr`/
        // `parse_last_expr`), before this function is ever reached for those
        // keywords -- `matches_keyword` is a stateless lookahead on
        // `self.pos`/`self.input` alone, so if it were going to match one of
        // those three names here, it already matched (and was handled) up
        // there instead. Confirmed unreachable both by that static argument
        // and empirically (an `unreachable!()` probe here survived the full
        // `jq_cli_tests`/`yq_cli_tests`/golden/doc-test suites). This mirrors
        // the already-documented #1986/#1519/#981 fact that `Builtin::Limit`/
        // `FirstStream`/`LastStream` are never constructed by the parser --
        // that remains true and those variants stay live (still matched in
        // `eval.rs`/`eval_generic.rs`/`walk.rs` and constructed directly by
        // tests); what's removed here is only this function's own dead
        // second attempt at recognizing the keywords, not the variants.

        // skip(n; expr) - skip first n outputs from expr
        if self.matches_keyword("skip") {
            self.reject_unless_jq_extensions("skip")?;
            let keyword_start = self.pos;
            self.consume_keyword("skip");
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`skip` alone is `skip/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            return Ok(self
                .parse_required_two_args(keyword_start)?
                .map(|(n, expr)| Builtin::Skip(Box::new(n), Box::new(expr))));
        }

        // nth(n; expr) or nth(n) - output only the nth value (0-indexed)
        // nth(n) without second arg is already handled by Phase 5 Builtin::Nth
        if self.matches_keyword("nth") {
            self.reject_unless_jq_extensions("nth")?;
            let keyword_start = self.pos;
            self.consume_keyword("nth");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`nth` alone is `nth/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            // #2863: consume the full argument, including comma generators.
            let n = self.parse_expr()?;
            self.skip_ws();
            if self.peek() == Some(';') {
                self.next();
                self.skip_ws();
                let expr = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![n, expr]);
                }
                self.next();
                return Ok(Some(Builtin::NthStream(Box::new(n), Box::new(expr))));
            }
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![n]);
            }
            self.next();
            // The single-argument form. (A "Phase 5 `Builtin::Nth`" arm this
            // comment used to defer to no longer exists -- this is the only
            // `nth` arm in the function; review, #2807.)
            return Ok(Some(Builtin::Nth(Box::new(n))));
        }

        // Note: `range(...)` is handled earlier in parse_primary via
        // parse_range_expr (Expr::Range), so it never reaches this builtin path.

        // isempty(expr) - returns true if expr produces no outputs
        if self.matches_keyword("isempty") {
            self.reject_unless_jq_extensions("isempty")?;
            let keyword_start = self.pos;
            self.consume_keyword("isempty");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|expr| Builtin::IsEmpty(Box::new(expr))));
        }

        // Phase 14: Recursive traversal (extends Phase 8)
        // recurse_down is an alias for recurse
        if self.matches_keyword("recurse_down") {
            self.reject_unless_jq_extensions("recurse_down")?;
            self.consume_keyword("recurse_down");
            return Ok(Some(Builtin::RecurseDown));
        }

        // Phase 15: Date/Time functions
        //
        // #1907: `gmtime`/`localtime`/`mktime` are real yq's lexer rejecting
        // these outright (confirmed live, v4.53.3: "invalid input text
        // ...") -- jq-only surface, gated like the neighboring
        // `strftime`/`strptime` below, not real yq's own
        // `from_unix`/`to_unix`/`tz(...)` (Phase 21 below, left ungated
        // since real yq does accept those).
        if self.matches_keyword("gmtime") {
            self.reject_unless_jq_extensions("gmtime")?;
            self.consume_keyword("gmtime");
            return Ok(Some(Builtin::Gmtime));
        }
        if self.matches_keyword("localtime") {
            self.reject_unless_jq_extensions("localtime")?;
            self.consume_keyword("localtime");
            return Ok(Some(Builtin::Localtime));
        }
        if self.matches_keyword("mktime") {
            self.reject_unless_jq_extensions("mktime")?;
            self.consume_keyword("mktime");
            return Ok(Some(Builtin::Mktime));
        }
        if self.matches_keyword("format") {
            self.reject_unless_jq_extensions("format")?;
            let keyword_start = self.pos;
            self.consume_keyword("format");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|name| Builtin::FormatNamed(Box::new(name))));
        }
        if self.matches_keyword("strflocaltime") {
            self.reject_unless_jq_extensions("strflocaltime")?;
            let keyword_start = self.pos;
            self.consume_keyword("strflocaltime");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|fmt| Builtin::Strflocaltime(Box::new(fmt))));
        }
        if self.matches_keyword("strftime") {
            self.reject_unless_jq_extensions("strftime")?;
            let keyword_start = self.pos;
            self.consume_keyword("strftime");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|fmt| Builtin::Strftime(Box::new(fmt))));
        }
        if self.matches_keyword("strptime") {
            self.reject_unless_jq_extensions("strptime")?;
            let keyword_start = self.pos;
            self.consume_keyword("strptime");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|fmt| Builtin::Strptime(Box::new(fmt))));
        }
        // #1907: same jq-only gating as gmtime/localtime/mktime above --
        // confirmed live (v4.53.3) real yq's lexer rejects all four of
        // these too.
        if self.matches_keyword("todateiso8601") {
            self.reject_unless_jq_extensions("todateiso8601")?;
            self.consume_keyword("todateiso8601");
            return Ok(Some(Builtin::Todateiso8601));
        }
        if self.matches_keyword("fromdateiso8601") {
            self.reject_unless_jq_extensions("fromdateiso8601")?;
            self.consume_keyword("fromdateiso8601");
            return Ok(Some(Builtin::Fromdateiso8601));
        }
        if self.matches_keyword("todate") {
            self.reject_unless_jq_extensions("todate")?;
            self.consume_keyword("todate");
            return Ok(Some(Builtin::Todate));
        }
        if self.matches_keyword("fromdate") {
            self.reject_unless_jq_extensions("fromdate")?;
            self.consume_keyword("fromdate");
            return Ok(Some(Builtin::Fromdate));
        }

        // Phase 21: Extended Date/Time functions (yq)
        if self.matches_keyword("from_unix") {
            self.consume_keyword("from_unix");
            return Ok(Some(Builtin::FromUnix));
        }
        if self.matches_keyword("to_unix") {
            self.consume_keyword("to_unix");
            return Ok(Some(Builtin::ToUnix));
        }
        if self.matches_keyword("tz") {
            let keyword_start = self.pos;
            self.consume_keyword("tz");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|zone| Builtin::Tz(Box::new(zone))));
        }
        // #5863: yq's datetime layout operators.
        if self.matches_keyword("format_datetime") {
            let keyword_start = self.pos;
            self.consume_keyword("format_datetime");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|format| Builtin::FormatDatetime(Box::new(format))));
        }
        if self.matches_keyword("with_dtf") {
            let keyword_start = self.pos;
            self.consume_keyword("with_dtf");
            return Ok(self
                .parse_required_two_args_or_comma(keyword_start)?
                .map(|(layout, body)| Builtin::WithDtf(Box::new(layout), Box::new(body))));
        }

        // Phase 17: Combinations
        if self.matches_keyword("combinations") {
            self.reject_unless_jq_extensions("combinations")?;
            let keyword_start = self.pos;
            self.consume_keyword("combinations");
            self.skip_ws();
            if self.peek() == Some('(') {
                self.next(); // consume '('
                self.skip_ws();
                let n = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(')') {
                    return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![n]);
                }
                self.next();
                return Ok(Some(Builtin::CombinationsN(Box::new(n))));
            }
            return Ok(Some(Builtin::Combinations));
        }

        // Phase 18: Additional math functions
        if self.matches_keyword("trunc") {
            self.reject_unless_jq_extensions("trunc")?;
            self.consume_keyword("trunc");
            return Ok(Some(Builtin::Trunc));
        }

        // Phase 19: Type conversion
        if self.matches_keyword("toboolean") {
            self.reject_unless_jq_extensions("toboolean")?;
            self.consume_keyword("toboolean");
            return Ok(Some(Builtin::ToBoolean));
        }

        // #6081: yq's `eval`, which parses a string at run time. jq has no such builtin, so the
        // jq-mode parser leaves the name undefined.
        if self.mode == ParserMode::Yq && self.matches_keyword("eval") {
            let keyword_start = self.pos;
            self.consume_keyword("eval");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|expr| Builtin::EvalExpr(Box::new(expr), self.jq_extensions)));
        }

        // Phase 22: File operations (yq)
        if self.matches_keyword("load") {
            let keyword_start = self.pos;
            self.consume_keyword("load");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|file_expr| Builtin::Load(Box::new(file_expr), LoadKind::Document)));
        }
        // #6985: yq's text loaders, `load_str` and `load_base64` (their other spellings are in
        // `YQ_SPELLINGS`). Not jq names, so a jq-mode program may define them.
        if self.mode == ParserMode::Yq {
            let loader = if self.matches_keyword("load_str") {
                Some(("load_str", LoadKind::Text))
            } else if self.matches_keyword("load_base64") {
                Some(("load_base64", LoadKind::Base64))
            } else if self.matches_keyword("load_props") {
                Some(("load_props", LoadKind::Props))
            } else if self.matches_keyword("load_xml") {
                Some(("load_xml", LoadKind::Xml))
            } else {
                None
            };
            if let Some((name, kind)) = loader {
                let keyword_start = self.pos;
                self.consume_keyword(name);
                return Ok(self
                    .parse_required_single_arg(keyword_start)?
                    .map(|file_expr| Builtin::Load(Box::new(file_expr), kind)));
            }
        }

        // #7025: yq's `system(command)` and `system(command; args)`; not a jq name.
        if self.mode == ParserMode::Yq
            && self.matches_keyword("system")
            && !self.shadowable_defs.contains("system")
        {
            let keyword_start = self.pos;
            self.consume_keyword("system");
            self.skip_ws();
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let command = self.parse_expr()?;
            self.skip_ws();
            let args = if self.peek() == Some(';') {
                self.next();
                self.skip_ws();
                let args = self.parse_expr()?;
                self.skip_ws();
                Some(Box::new(args))
            } else {
                None
            };
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ')', vec![command]);
            }
            self.next();
            return Ok(Some(Builtin::System(Box::new(command), args)));
        }

        // Phase 23: Position-based navigation (succinctly extension)
        // at_offset(n) - jump to node at byte offset n (0-indexed)
        if self.matches_keyword("at_offset") {
            let keyword_start = self.pos;
            self.consume_keyword("at_offset");
            return Ok(self
                .parse_required_single_arg(keyword_start)?
                .map(|offset_expr| Builtin::AtOffset(Box::new(offset_expr))));
        }

        // at_position(line; col) - jump to node at line/column (1-indexed)
        if self.matches_keyword("at_position") {
            let keyword_start = self.pos;
            self.consume_keyword("at_position");
            self.skip_ws();
            // #2807: no `(` at all is a wrong-arity call before any
            // argument exists -- rewind and let the generic fallback
            // resolve it (`at_position` alone is `at_position/0 is not defined` in jq
            // 1.7.1, not a syntax error). The reparse is arity-0, so the
            // #2686 exponent this function's other checkpoints avoid does
            // not arise here.
            if let Err(early) = self.expect_or_none('(', keyword_start) {
                return early;
            }
            self.next();
            self.skip_ws();
            let line_expr = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(';') {
                return self.builtin_wrong_arity_or_expect(keyword_start, ';', vec![line_expr]);
            }
            self.next();
            self.skip_ws();
            let col_expr = self.parse_expr()?;
            self.skip_ws();
            if self.peek() != Some(')') {
                return self.builtin_wrong_arity_or_expect(
                    keyword_start,
                    ')',
                    vec![line_expr, col_expr],
                );
            }
            self.next();
            return Ok(Some(Builtin::AtPosition(
                Box::new(line_expr),
                Box::new(col_expr),
            )));
        }

        Ok(None)
    }

    /// Check if current character is an expression terminator (ends a primary expression).
    /// This includes structural characters and infix operators.
    fn is_expr_terminator(&self) -> bool {
        match self.peek() {
            // Structural terminators
            Some(',' | ')' | ']' | '}' | '|' | ':' | ';' | '?') => true,
            // Arithmetic operators
            Some('+' | '-' | '*' | '/' | '%') => true,
            // Comparison operators
            Some('=' | '!' | '<' | '>') => true,
            // Keywords that follow expressions
            Some('a') if self.matches_keyword("and") || self.matches_keyword("as") => true,
            Some('o') if self.matches_keyword("or") => true,
            // Conditional keywords
            Some('t') if self.matches_keyword("then") => true,
            Some('e')
                if self.matches_keyword("elif")
                    || self.matches_keyword("else")
                    || self.matches_keyword("end") =>
            {
                true
            }
            Some('c') if self.matches_keyword("catch") => true,
            _ => false,
        }
    }

    /// #3316: desugars a format-prefixed string (`@fmt "lit\(E)lit"`) into
    /// the same shape a bare interpolation parses to, with each `\(E)`
    /// rewritten to `E | @fmt` -- jq's own `gen_format(E, fmt)` rule. Routed
    /// through [`map_subexprs`] rather than a hand-rolled `StringPart` walk,
    /// so a future change to that shape (a new `StringPart` variant, a
    /// different traversal contract) updates this call site the same way it
    /// updates every other one-level `Expr` walk in the parser/evaluator.
    /// `s` is always what [`Self::parse_string_or_interpolation`] returns --
    /// `Expr::Literal(Literal::String(_))` or `Expr::StringInterpolation`,
    /// both of which `map_subexprs` already has a correct arm for, so a
    /// plain literal (no `\(...)`) passes through unchanged (cloned), matching
    /// jq leaving the format unrun for a literal with no interpolation.
    /// `format` is cloned once per `\(...)` slot; `FormatType`/`Expr` are
    /// cheap to clone and every slot needs its own copy of the same format.
    ///
    /// #3369: when `e` is itself already a multi-stage `Expr::Pipe` (e.g.
    /// `\(key|tostring)`), append `format` to that *same* flat `Vec` rather
    /// than wrapping the whole thing in a fresh, nested `Pipe` -- pipe is
    /// associative (`(A|B)|C` == `A|B|C`), so this changes nothing about
    /// what the expression evaluates to, but it keeps this slot's own
    /// desugared shape exactly as flat as a plain (non-format) `\(key|
    /// tostring)` already parses to. That flatness is load-bearing:
    /// `eval_path_context_pipe_owned` (#3362/#3373) recognizes `key`/
    /// `parent`/`parent(n)` only as its *own* pipe's first element --
    /// nesting one more nested `Pipe` around it (the pre-fix behavior)
    /// hid `key` one level deeper than that check ever looks, so
    /// `path(@base64 "\(key|tostring)")` silently produced nothing instead
    /// of raising the same "Invalid path expression" the bare, unwrapped
    /// `path(@base64 "\(key)")` already correctly does.
    fn apply_format_to_interpolation(s: Expr, format: &Expr) -> Expr {
        map_subexprs(&s, &mut |e: &Expr| {
            if let Expr::Pipe(stages) = e {
                let mut stages = stages.clone();
                stages.make_mut().push(format.clone());
                Expr::Pipe(stages)
            } else {
                Expr::Pipe(vec![e.clone(), format.clone()].into())
            }
        })
    }

    /// Whether the cursor is at yq's empty parentheses ([`empty_parens_len`]).
    fn at_empty_parens(&self) -> bool {
        empty_parens_len(&self.input[self.pos..]).is_some()
    }

    /// Consume any number of empty parentheses, and the blanks after them.
    fn skip_yq_empty_parens(&mut self) -> bool {
        let mut read = false;
        while let Some(len) = empty_parens_len(&self.input[self.pos..]) {
            self.pos += len;
            self.skip_ws();
            read = true;
        }
        read
    }

    /// Whether the `(` of an operator's argument follows the name just consumed. The cursor is
    /// left on the `(` if so, and at the name's end if not, where yq's `any()` is the bare `any`.
    fn opens_argument(&mut self) -> bool {
        let name_end = self.pos;
        self.skip_ws();
        if self.peek() == Some('(') && !(self.mode == ParserMode::Yq && self.at_empty_parens()) {
            return true;
        }
        self.pos = name_end;
        false
    }

    /// The word the cursor is just past when it is one of `words`, and not a field or variable
    /// of that name.
    fn just_read_word(&self, words: &[&str]) -> Option<&'a str> {
        let input = self.input;
        let before = &input[..self.pos];
        // A hyphen continues a yq identifier (`$my-key`); a leading one is a minus.
        let mut start = before
            .trim_end_matches(|c: char| is_ident_continue_char(c) || c == '-')
            .len();
        start += before[start..].len() - before[start..].trim_start_matches('-').len();
        if before[..start].ends_with('@') {
            start -= 1;
        }
        if before[..start].ends_with(['.', '$']) {
            return None;
        }
        let word = &before[start..];
        words.contains(&word).then_some(word)
    }

    /// What yq allows straight after a zero-argument operator written bare (#9078): empty
    /// parentheses, which this consumes, and after most of them no traversal at all. Whether it
    /// consumed any.
    fn read_after_yq_bare_operator(&mut self) -> Result<bool, ParseError> {
        // A field name may end in any word (`.my-key`, `.a?length`, `.a+keys`).
        if self.mode != ParserMode::Yq || self.pos == self.yq_field_name_end {
            return Ok(false);
        }
        let ends_the_term = self.just_read_word(YQ_BARE_ENDS_THE_TERM);
        let Some(name) = ends_the_term.or_else(|| self.just_read_word(YQ_BARE_TAKES_A_TRAVERSAL))
        else {
            return Ok(false);
        };
        let after_word = self.pos;
        self.skip_ws();
        let parens = self.skip_yq_empty_parens();
        // Already read, as a stage of its own (`Self::hoist_yq_min_max_traversal`).
        if parens && self.pos == self.yq_min_max_traversal.0 {
            self.yq_min_max_traversal.0 = 0;
            self.pos = self.yq_min_max_traversal.1;
        }
        // yq reads `X | length().b` as `X | length | .b` (#9176), but applies a bracket straight
        // after `length()` or `parent()` to `X`: that is read only where
        // [`Self::hoist_yq_min_max_traversal`] has already skipped it, and is otherwise refused
        // like the bare spelling.
        let mut refused = match self.peek() {
            Some('[') => ends_the_term.is_some() || (parens && name == "parent"),
            Some('.') => {
                ends_the_term.is_some() && (!parens || YQ_PARENS_END_THE_TERM.contains(&name))
            }
            _ => false,
        };
        // A write through `root().b` would be dropped here where yq makes it, so record it for
        // [`Self::refuse_yq_min_max_writes`] and refuse it when hoists are not tracked (`eval`).
        if parens && name == "root" && self.peek() == Some('.') {
            if let Some(hoists) = &mut self.yq_min_max_hoists {
                hoists.push(self.pos);
            } else {
                refused = true;
            }
        }
        if refused && !self.jq_extensions {
            return Err(ParseError::new(
                format!("bad expression, please check expression syntax: after {name}"),
                self.pos,
            ));
        }
        if parens {
            self.yq_parens_end = self.pos;
        } else {
            self.pos = after_word;
        }
        Ok(parens)
    }

    /// Whether an arithmetic, `//`, or comparison operator (and not any assignment) follows in yq
    /// mode: what [`Self::hoist_yq_min_max_traversal`] reads into `min()` / `max()` (#9176).
    fn at_yq_min_max_chain_op(&self) -> bool {
        let two = self.peek_str(2);
        if matches!(two, "+=" | "-=" | "*=" | "/=" | "%=" | "|=") || self.peek_str(3) == "//=" {
            return false;
        }
        matches!(self.peek(), Some('+' | '-' | '*' | '/' | '%' | '<' | '>'))
            || matches!(two, "==" | "!=")
    }

    /// yq mode: read an arithmetic / `//` / comparison chain rooted at `base`, for
    /// [`Self::hoist_yq_min_max_traversal`] (#9176).
    #[inline(never)]
    fn parse_yq_min_max_chain(&mut self, base: Expr) -> Result<Expr, ParseError> {
        let left = self.parse_yq_arithmetic_from(base)?;
        match self.take_comparison_op() {
            None => Ok(left),
            Some(op) => self.parse_comparison_rest(left, op),
        }
    }

    /// Step past any enclosing `(`, `[`, or non-bare prefix builtin call (`map(`, `select(`, ...)
    /// whose open delimiter sits on yq's operator stack without pushing a value (#9176).
    #[cold]
    #[inline(never)]
    fn skip_yq_hoist_wrappers(&mut self) {
        loop {
            match self.peek() {
                Some('(' | '[') => {
                    self.next();
                    self.skip_ws();
                }
                Some(c) if is_ident_start_char(c) => {
                    let saved = self.pos;
                    let rest = &self.input[self.pos..];
                    let len = rest
                        .find(|ch: char| !is_ident_continue_char(ch))
                        .unwrap_or(rest.len());
                    let name = &rest[..len];
                    self.pos += len;
                    self.skip_ws();
                    let is_wrapper = self.peek() == Some('(')
                        && !self.at_empty_parens()
                        && !matches!(name, "strenv" | "and" | "or" | "as" | "ireduce")
                        && !YQ_BARE_ENDS_THE_TERM.contains(&name)
                        && (!YQ_BARE_TAKES_A_TRAVERSAL.contains(&name) || name == "first");
                    if is_wrapper {
                        self.next();
                        self.skip_ws();
                    } else {
                        self.pos = saved;
                        break;
                    }
                }
                _ => break,
            }
        }
    }

    /// yq mode, at the start of an operand that follows another (after `|`, `,`, `:`, `and`, `or`,
    /// a comparison, or an arithmetic/`//` operator): when the operand, alone or first inside `(`,
    /// `[` or a prefix builtin call (`map(`, `select(`, ...), is a zero-argument operator written
    /// with `()` and then a traversal that yq applies to the operator's input, move that traversal
    /// ahead of the operator (attaching dotless brackets and `min()`/`max()` binary chains to the
    /// immediately preceding operand so computed keys and right-hand sides read that operand's
    /// input, as yq does) and leave the cursor where it was, for the caller to read the stage as
    /// the operator ([`Self::yq_min_max_traversal`] has [`Self::read_after_yq_bare_operator`] skip
    /// it).
    ///
    /// yq's brackets have precedence 50, which its operators do not exceed, so they apply to the
    /// preceding operand: `X | Y | length()[.k]` is `X | Y[.k] | length`, and a `.b` after them
    /// reads the answer, as does arithmetic, a comparison, `//` or `as` (`length()[0] + 1` is
    /// `X | .[0] | length + 1`, #9176). `min` and `max` have precedence 40, under the 45 of `.`
    /// and the 40–42 of arithmetic, `//`, and comparisons, so `X | Y | min().b + .c` is
    /// `X | ((Y | .b) + .c) | min` and `X | [min().b]` is `X | .b | [min]`. After arithmetic or
    /// `//` (precedence 41–42), `allow_bare_loose` is false because an unwrapped `min()`/`max()`
    /// pops the arithmetic operator before `.b` arrives, while a `(`, `[` or prefix call wrapper
    /// shields it (`X + (min().b)`).
    #[cold]
    #[inline(never)]
    fn hoist_yq_min_max_traversal(
        &mut self,
        stages: &mut Vec<Expr>,
        last_stage_start: usize,
        allow_loose_as: bool,
        allow_bare_loose: bool,
    ) -> Result<Option<(String, Expr)>, ParseError> {
        let start = self.pos;
        self.skip_yq_hoist_wrappers();
        let wrapped = self.pos != start;
        let rest = &self.input[self.pos..];
        let len = rest
            .find(|c: char| !is_ident_continue_char(c) && c != '@')
            .unwrap_or(rest.len());
        let word = &rest[..len];
        // yq's lexer refuses `add()[0]` and `env()[0]`.
        if (YQ_BARE_ENDS_THE_TERM.contains(&word) && !matches!(word, "add" | "env"))
            || word == "parent"
        {
            let loose = matches!(word, "min" | "max");
            if loose && !allow_bare_loose && !wrapped {
                self.pos = start;
                return Ok(None);
            }
            self.pos += len;
            self.skip_ws();
            if self.skip_yq_empty_parens() {
                let at = self.pos;
                let call_sites_len = self.call_sites.len();
                let var_sites_len = self.var_sites.len();
                let break_sites_len = self.break_sites.len();
                let hoists_len = self.yq_min_max_hoists.as_ref().map_or(0, Vec::len);
                let saved_parens_end = self.yq_parens_end;
                let saved_key_context_seq = self.yq_key_context_seq;
                let saved_parent_bracket = self.yq_parent_bracket;
                let mut replace_prev = false;
                let mut traversal = match self.peek() {
                    Some('.') if loose => match self.parse_primary()? {
                        Expr::Identity
                        | Expr::RecursiveDescent
                        | Expr::RecursiveDescentWithKeys => None,
                        step => Some(step),
                    },
                    Some('[') => {
                        replace_prev = true;
                        let prev = stages[last_stage_start..].to_vec();
                        match self.parse_yq_hoist_brackets(prev)? {
                            Some(brackets) if loose => Some(self.parse_postfix(brackets)?),
                            other => other,
                        }
                    }
                    _ => None,
                };
                self.skip_ws();
                if loose && self.at_yq_min_max_chain_op() {
                    if let Some(base) = traversal.take() {
                        let lhs = if replace_prev {
                            base
                        } else {
                            let mut lhs_stages = stages[last_stage_start..].to_vec();
                            push_pipe_stage(&mut lhs_stages, base, true);
                            replace_prev = true;
                            Expr::pipe(lhs_stages)
                        };
                        traversal = Some(self.parse_yq_min_max_chain(lhs)?);
                        self.skip_ws();
                    }
                }
                // `X | Y | min().b as $v | B` in yq binds `(Y | .b)` to `$v` and passes `X` into
                // `min | B` because `as` (precedence 40) pops `SHORT_PIPE(Y, b)` before `min`;
                // comparisons also sit at precedence 40 and right-associate with `as`, which yq
                // refuses (`must use variable with a pipe`).
                if loose && allow_loose_as && self.matches_keyword("as") {
                    if let Some(base) = traversal
                        .take()
                        .filter(|t| !matches!(t, Expr::Compare { .. }) && is_yq_min_max_chain_ok(t))
                    {
                        self.consume_keyword("as");
                        self.skip_ws();
                        if self.peek() == Some('$') {
                            self.next();
                            let var = self.parse_variable_name()?;
                            self.skip_ws();
                            if self.peek() == Some('|') && self.peek_str(2) != "|=" {
                                let bound = if replace_prev {
                                    base
                                } else {
                                    let mut lhs_stages = stages[last_stage_start..].to_vec();
                                    push_pipe_stage(&mut lhs_stages, base, true);
                                    Expr::pipe(lhs_stages)
                                };
                                self.yq_min_max_traversal = (at, self.pos);
                                if let Some(hoists) = &mut self.yq_min_max_hoists {
                                    hoists.push(at);
                                }
                                stages.truncate(last_stage_start);
                                self.pos = start;
                                return Ok(Some((var, bound)));
                            }
                        }
                    }
                }
                let ends_the_operand = match self.peek() {
                    None | Some(',' | ')' | ']' | '}' | ';') => true,
                    Some('.' | '+' | '-' | '*' | '/' | '%' | '<' | '>') => !loose,
                    Some('|') => self.peek_str(2) != "|=",
                    Some('=' | '!') => !loose && matches!(self.peek_str(2), "==" | "!="),
                    _ => {
                        self.matches_keyword("and")
                            || self.matches_keyword("or")
                            || (!loose && self.matches_keyword("as"))
                    }
                };
                let fits = |t: &Expr| ends_the_operand && (!loose || is_yq_min_max_chain_ok(t));
                if let Some(traversal) = traversal.filter(fits) {
                    self.yq_min_max_traversal = (at, self.pos);
                    if let Some(hoists) = &mut self.yq_min_max_hoists {
                        hoists.push(at);
                    }
                    if replace_prev {
                        stages.truncate(last_stage_start);
                    }
                    push_pipe_stage(stages, traversal, true);
                } else {
                    self.call_sites.truncate(call_sites_len);
                    self.var_sites.truncate(var_sites_len);
                    self.break_sites.truncate(break_sites_len);
                    if let Some(hoists) = &mut self.yq_min_max_hoists {
                        hoists.truncate(hoists_len);
                    }
                    self.yq_parens_end = saved_parens_end;
                    self.yq_key_context_seq = saved_key_context_seq;
                    self.yq_parent_bracket = saved_parent_bracket;
                }
            }
        }
        self.pos = start;
        Ok(None)
    }

    /// yq mode, right after `,`, `:`, `and`, `or`, a comparison or an arithmetic/`//` operator:
    /// when the next operand starts with `min().b`, `max().b`, `length()[0]` or a sibling whose
    /// traversal/brackets steal the preceding stack item, attach that traversal to `prev` (#9176).
    #[inline(never)]
    fn hoist_yq_traversal_onto(
        &mut self,
        prev: &mut Expr,
        allow_bare_loose: bool,
    ) -> Result<(), ParseError> {
        if self.yq_min_max_hoists.is_none()
            || !self
                .peek()
                .is_some_and(|c| matches!(c, '(' | '[' | '@') || is_ident_start_char(c))
        {
            return Ok(());
        }
        let mut stages = vec![core::mem::replace(prev, Expr::Identity)];
        self.hoist_yq_min_max_traversal(&mut stages, 0, false, allow_bare_loose)?;
        *prev = Expr::pipe(stages);
        Ok(())
    }

    /// The run of brackets at the cursor (`[0][]`, `[.k]`, `[$i:]`) attached to `prev`, or `None`
    /// when the first bracket starts with `:`, which yq refuses after `()` (`length()[:1]`,
    /// `length()[:$i]`, but not `length()[0][:1]`).
    fn parse_yq_hoist_brackets(
        &mut self,
        mut chain: Vec<Expr>,
    ) -> Result<Option<Expr>, ParseError> {
        let open = self.pos;
        self.next();
        self.skip_ws();
        if self.peek() == Some(':') {
            return Ok(None);
        }
        self.pos = open;
        let mut dotless = matches!(chain.as_slice(), [one] if yq_marks_dotless_brackets_after(one));
        let mut contexts = Vec::new();
        while self.peek() == Some('[') {
            let bracket = self.parse_index_bracket_with_optional("")?;
            let bracket = self.keep_string_key_after_sum_or_merge(&chain, bracket);
            match bracket {
                Bracket::Static(step) if dotless && !yq_bracket_iterates(&step) => {
                    chain.push(Expr::yq_dotless_bracket_of(step));
                }
                bracket => {
                    let mark_dynamic = dotless && matches!(bracket, Bracket::Dynamic { .. });
                    if matches!(bracket, Bracket::DynamicSlice { .. }) {
                        dotless = false;
                    }
                    push_bracket_from(
                        &mut chain,
                        0,
                        bracket,
                        true,
                        &mut contexts,
                        &mut self.yq_key_context_seq,
                    );
                    if let Some(last) = mark_dynamic.then(|| chain.pop()).flatten() {
                        chain.push(Expr::yq_dotless_index_expr_of(last));
                    }
                }
            }
            self.skip_ws();
        }
        Ok(Some(Expr::pipe(chain)))
    }

    /// yq mode: the value of an assignment (`= |= += -=`) was read from `start` up to the cursor. It
    /// is copied to the target, so nothing outside it can write to what a `min()` inside it picks:
    /// when nothing inside it writes either, [`Self::refuse_yq_min_max_writes`] need not count the
    /// traversals moved in it.
    fn settle_yq_min_max_value(&mut self, start: usize) {
        if let Some(hoists) = self.yq_min_max_hoists.as_mut().filter(|h| !h.is_empty()) {
            if !yq_text_may_write(&self.input[start..self.pos]) {
                hoists.retain(|&at| at < start);
            }
        }
    }

    /// Refuse a program that writes anywhere and holds a `min().b` (or `length()[0]`) that is not in
    /// the value written (#9176). yq writes to the element `min` picked, however the write reaches it
    /// (the target, a later stage, a variable), and here that write is dropped.
    fn refuse_yq_min_max_writes(&self) -> Result<(), ParseError> {
        match self.yq_min_max_hoists.as_ref().and_then(|h| h.first()) {
            Some(&at) if yq_text_may_write(self.input) => Err(ParseError::new(
                "bad expression, please check expression syntax: a traversal after an operator's () in an expression that writes",
                at,
            )),
            _ => Ok(()),
        }
    }

    /// Whether `left`, an assignment's target, is a metadata getter that was written with empty
    /// parentheses (`style()`, `(tag())`): [`Self::read_after_yq_bare_operator`] noted where its
    /// `()` ended, and only closing parentheses, `?` and blanks follow it up to the operator.
    fn is_getter_written_with_parens(&self, left: &Expr) -> bool {
        let mut target = left;
        while let Expr::Paren(inner) | Expr::Optional(inner) = target {
            target = inner;
        }
        self.mode == ParserMode::Yq
            && self.yq_parens_end != 0
            && yq_is_metadata_getter(target)
            && self.input[self.yq_parens_end..self.pos]
                .chars()
                .all(|c| c == ')' || c == '?' || is_program_whitespace(c))
    }

    /// Whether an assignment operator (`=`, `|=`, `//=`, `+=`, `-=`, `/=`, `%=`, `*=`) is next.
    fn at_assignment_operator(&self) -> bool {
        let two = self.peek_str(2);
        let one_of_two = two.len() == 2 && two.ends_with('=') && two != "==";
        two == "|=" || self.peek_str(3) == "//=" || one_of_two || self.peek() == Some('=')
    }

    /// #2741: applies `parse_postfix` in jq mode, leaves `expr` untouched in
    /// yq mode. Shared by the string, `@format`, and number-literal arms of
    /// `parse_primary_inner` -- unlike #2667's own array/object-literal
    /// fix (which real yq happens to accept the identical postfix shape
    /// for, `[1,2][0]`/`{"a":1}.a`), real yq rejects a postfix chain
    /// applied directly to any of these three literal kinds at parse time
    /// (`bad expression, please check expression syntax`, confirmed live
    /// against v4.53.3 for `"abc"[0:1]`, `1[0]` and `@base64[0]`), so
    /// widening unconditionally would introduce a new divergence rather
    /// than close one.
    fn postfix_if_jq(&mut self, expr: Expr) -> Result<Expr, ParseError> {
        if self.mode == ParserMode::Jq {
            self.parse_postfix(expr)
        } else {
            // `@json()`, `@base64().b`: the yq-mode rules for a bare operator apply here too.
            if self.read_after_yq_bare_operator()? && self.peek() == Some('.') {
                return self.parse_postfix(expr);
            }
            Ok(expr)
        }
    }

    /// The key generator for a pattern written in brackets: marked as such in a `del()`
    /// argument, the one place yq tells `.["a*"]` from `.a*` (#9270).
    fn bracket_wildcard(&self, pattern: &str) -> Expr {
        Expr::yq_wildcard_keys_after(&[], pattern, self.keep_bracket_keys)
    }

    /// In yq mode, a bracket's list of literal keys with a pattern among them, each pattern as
    /// the keys it matches (#9270), among them the ones the keys before it create (#7193).
    /// `None` for any other key.
    fn wildcard_key_list(&self, key: &Expr) -> Option<Expr> {
        fn literals<'e>(key: &'e Expr, out: &mut Vec<&'e Literal>) -> bool {
            match key {
                Expr::Paren(inner) => literals(inner, out),
                Expr::Comma(parts) => parts.iter().all(|part| literals(part, out)),
                Expr::Literal(lit) => {
                    out.push(lit);
                    true
                }
                _ => false,
            }
        }
        let mut parts = Vec::new();
        if self.mode != ParserMode::Yq || !literals(key, &mut parts) || parts.len() < 2 {
            return None;
        }
        let pattern =
            |lit: &&Literal| matches!(lit, Literal::String(name) if Expr::is_yq_key_pattern(name));
        if !parts.iter().any(pattern) {
            return None;
        }
        let mut earlier = Vec::new();
        let mut keys = Vec::new();
        for lit in parts {
            let owned = super::eval::literal_to_owned(lit);
            // A repeated text in the same list reads what its first step created (#7193).
            keys.push(match lit {
                Literal::String(name) if Expr::is_yq_key_pattern(name) => {
                    let wildcard =
                        Expr::yq_wildcard_keys_after(&earlier, name, self.keep_bracket_keys);
                    super::eval::push_yq_earlier_value(&owned, &mut earlier);
                    wildcard
                }
                _ => super::eval::push_yq_earlier_value(&owned, &mut earlier)
                    .unwrap_or_else(|| Expr::Literal(lit.clone())),
            });
        }
        Some(Expr::Comma(keys))
    }

    /// Parse postfix operations (field access, indexing) after a primary expression.
    /// `.name` as an [`Expr::Field`], or in yq mode a wildcard key (`*`/`?`) as
    /// the generator over the keys it matches (#3374).
    fn field_or_wildcard(&self, name: String) -> Expr {
        if self.mode == ParserMode::Yq && Expr::is_yq_key_pattern(&name) {
            Expr::index_by(Expr::Identity, Expr::yq_wildcard_keys(&name))
        } else {
            Expr::Field(name)
        }
    }

    /// #4361: in yq mode `(A + B)["k"]` and `(A * B)["k"]` read an absent key as nothing, where
    /// `(A + B).k` and `(A + B) | .["k"]` read it as `null`. The folded [`Expr::Field`] cannot
    /// tell the bracket from the dot, so a string key straight after such a head stays the
    /// computed key it is, as in a `del()` argument (#2126). A whole-number key does the same
    /// (#5460): `(A + B)[0]` on a mapping is nothing in yq, where the folded [`Expr::Index`] reads
    /// `null`. [`Self::fold_sum_or_merge_key`] undoes either for an assignment's target.
    fn keep_string_key_after_sum_or_merge(&self, chain: &[Expr], bracket: Bracket) -> Bracket {
        if self.mode != ParserMode::Yq || chain.len() != 1 || !chain[0].is_sum_or_merge() {
            return bracket;
        }
        match bracket {
            Bracket::Static(Expr::Optional(inner)) => match Self::computed_key_of_folded(*inner) {
                Ok(key) => Bracket::Dynamic {
                    key,
                    optional: true,
                },
                Err(other) => Bracket::Static(Expr::Optional(Box::new(other))),
            },
            Bracket::Static(folded) => match Self::computed_key_of_folded(folded) {
                Ok(key) => Bracket::Dynamic {
                    key,
                    optional: false,
                },
                Err(other) => Bracket::Static(other),
            },
            other => other,
        }
    }

    /// The literal key a folded string or whole-number bracket was written with, or the
    /// expression back when it is neither.
    fn computed_key_of_folded(folded: Expr) -> Result<Expr, Expr> {
        match folded {
            Expr::Field(name) => Ok(Expr::Literal(Literal::String(name.into()))),
            Expr::Index { idx, key: None } => Ok(Expr::Literal(Literal::Int(idx))),
            // A spelled whole number keeps its spelling, so folding it back is `fold_index_key`.
            Expr::Index {
                key: Some(NumberKey::Literal(f, text)),
                ..
            } => Ok(Expr::Literal(Literal::NumberLiteral(
                NumberRepr::Float(f),
                text.into(),
            ))),
            Expr::Index {
                key: Some(NumberKey::Float(f)),
                ..
            } => Ok(Expr::Literal(Literal::Float(f))),
            other => Err(other),
        }
    }

    /// #10266: yq reads the operators after `del(X)` as part of what it deletes too: `del` has
    /// precedence 40, and its stack pops only a strictly higher one, so `del(X) + 1 == 2` is
    /// `del((X) + 1 == 2)`, while `|`, `and`, `or` and `,` end the argument.
    ///
    /// Read so only for a plain path `X` below the input and arithmetic and comparison operators with
    /// closed literals on their right. Over one input `X == LITERAL` names `X` whatever it answers, so
    /// `==` and `!=` with scalars are dropped: the `del` keeps the shape that the evaluators look for.
    /// Any other operator can fail on `X`'s type and has to stay, which hides the path from them in a
    /// nested expression (`(.a | del(.k) + 1) as $x | .`), so it joins at the top level alone.
    #[inline(never)]
    fn parse_yq_del_rest(&mut self, path: Expr) -> Result<Expr, ParseError> {
        let path = self.parse_yq_del_suffix(path)?;
        if yq_plain_path_below_input(&path) != Some(true) {
            return Ok(path);
        }
        let start = self.pos;
        let (mut equality, mut joins, mut read_one) = (true, true, false);
        let closed = loop {
            match self.take_yq_arithmetic_op() {
                Ok(Some(YqArithLink::Arith(_))) => equality = false,
                Ok(None) => match self.take_comparison_op() {
                    Some(CompareOp::Eq | CompareOp::Ne) => {}
                    Some(_) => equality = false,
                    None => break read_one,
                },
                _ => break false,
            }
            read_one = true;
            match self.skip_yq_literal(0) {
                Some(YqLiteral::Scalar) => {}
                Some(YqLiteral::Null) => joins = false,
                Some(YqLiteral::Collection) => equality = false,
                None => break false,
            }
        };
        let ends = closed
            && match self.peek() {
                None | Some(',' | ')' | ']' | '}' | ';') => true,
                Some('|') => self.peek_str(2) != "|=",
                _ => self.matches_keyword("and") || self.matches_keyword("or"),
            };
        if ends && equality {
            return Ok(path);
        }
        self.pos = start;
        if !(ends && joins && self.expr_depth == 1) {
            return Ok(path);
        }
        let left = self.parse_yq_arithmetic_from(Expr::Paren(Box::new(path)))?;
        match self.take_comparison_op() {
            Some(op) => self.parse_yq_comparison_tail(left, op),
            None => Ok(left),
        }
    }

    /// Step over a literal: a number in yq's range, a string without escapes, `true`, `false`, `null`, or a
    /// sequence or mapping of them that is not empty. `None` at anything else, with the cursor
    /// anywhere.
    fn skip_yq_literal(&mut self, depth: usize) -> Option<YqLiteral> {
        if depth > 16 {
            return None;
        }
        match self.peek()? {
            '"' => {
                self.next();
                while self.peek()? != '"' {
                    if self.peek() == Some('\\') {
                        return None;
                    }
                    self.next();
                }
                self.next();
                Some(YqLiteral::Scalar)
            }
            open @ ('[' | '{') => {
                let close = if open == '[' { ']' } else { '}' };
                loop {
                    self.next();
                    self.skip_ws();
                    if open == '{' {
                        // A mapping's key is a string: yq refuses a bare one.
                        if self.peek() != Some('"') {
                            return None;
                        }
                        self.skip_yq_literal(depth)?;
                        self.skip_ws();
                        if self.peek() != Some(':') {
                            return None;
                        }
                        self.next();
                        self.skip_ws();
                    }
                    self.skip_yq_literal(depth + 1)?;
                    self.skip_ws();
                    match self.peek()? {
                        ',' => {}
                        c if c == close => break,
                        _ => return None,
                    }
                }
                self.next();
                Some(YqLiteral::Collection)
            }
            '-' | '0'..='9' => {
                let start = self.pos;
                self.next();
                while self
                    .peek()
                    .is_some_and(|c| c == '.' || c.is_ascii_alphanumeric())
                {
                    self.next();
                }
                let text = &self.input[start..self.pos];
                let digits = text.strip_prefix('-').unwrap_or(text);
                // yq refuses an integer past 64 bits and a float past the largest finite one.
                let in_range = if digits.bytes().all(|b| b.is_ascii_digit()) {
                    text.parse::<i64>().is_ok()
                } else {
                    digits.starts_with(|c: char| c.is_ascii_digit())
                        && digits.ends_with(|c: char| c.is_ascii_digit())
                        && text.parse::<f64>().is_ok_and(f64::is_finite)
                };
                in_range.then_some(YqLiteral::Scalar)
            }
            _ => {
                for (word, literal) in [
                    ("true", YqLiteral::Scalar),
                    ("false", YqLiteral::Scalar),
                    ("null", YqLiteral::Null),
                ] {
                    if self.matches_keyword(word) {
                        self.consume_keyword(word);
                        return Some(literal);
                    }
                }
                None
            }
        }
    }

    /// #10254: yq reads the steps written after `del(X)` as part of what it deletes:
    /// `del(X).k`, `del(X)[0]` and `del(X)[]` are `del((X).k)`, `del((X)[0])` and `del((X)[])`.
    /// A plain path `X` joins the steps as one path, as `del(.a.k)` is written.
    #[inline(never)]
    fn parse_yq_del_suffix(&mut self, path: Expr) -> Result<Expr, ParseError> {
        self.skip_ws();
        if !matches!(self.peek(), Some('.' | '[')) {
            return Ok(path);
        }
        let head = if is_plain_path(&path) {
            path
        } else {
            Expr::Paren(Box::new(path))
        };
        Ok(match self.parse_postfix(head)? {
            Expr::Pipe(stages) => {
                let mut steps = stages.to_vec();
                match steps.first() {
                    Some(Expr::Identity) => {
                        steps.remove(0);
                    }
                    Some(Expr::Pipe(head)) => {
                        let head = head.to_vec();
                        steps.splice(..1, head);
                    }
                    _ => {}
                }
                Expr::pipe(steps)
            }
            other => other,
        })
    }

    fn parse_postfix(&mut self, mut expr: Expr) -> Result<Expr, ParseError> {
        self.read_after_yq_bare_operator()?;
        // #8053: whether a bracket read now follows the term with nothing but brackets between, so
        // that it is marked ([`Expr::yq_dotless_bracket_of`]). Only after a term the empty-stage
        // rule can re-emit and that is one stage of a pipe: not a path, a call or a pipe in
        // parentheses, whose brackets keep their plain form.
        let mut dotless = self.mode == ParserMode::Yq && yq_marks_dotless_brackets_after(&expr);
        let mut chain = vec![expr];
        // #8048: whether a `.name` step was read. yq's lexer joins one to what precedes it with
        // a `.` operator (`SHORT_PIPE`), which binds looser than a bracket's traversal, so a later
        // bracket's traversal is inside that `.` operator's right side.
        let mut dotted = false;
        // #8439: where the traversal a computed key belongs to starts, in yq ([`push_bracket_from`]):
        // the last `.name` step or `.[`, or the term itself.
        let mut segment = 0;
        let yq = self.mode == ParserMode::Yq;
        // #8439: the first-node bindings a key after a fan-out reads ([`yq_first_node_key`]).
        let mut contexts: Vec<(String, Expr)> = Vec::new();

        loop {
            self.skip_ws();

            match self.peek() {
                Some('.') => {
                    self.next();
                    dotless = false;
                    let dot_end = self.pos;
                    self.skip_ws_after_dot();

                    // #5447: `.a. b` and `.a . b` are syntax errors in jq; a quote or a bracket
                    // after the gap (`.a . "b"`, `.a .["b"]`) is still a suffix. In yq (#5452)
                    // all three are.
                    if self.pos > dot_end
                        && match self.mode {
                            ParserMode::Jq => self.peek().is_some_and(is_ident_start_char),
                            ParserMode::Yq => {
                                self.peek().is_some_and(is_ident_start_char)
                                    || matches!(self.peek(), Some('"' | '['))
                            }
                        }
                    {
                        return Err(ParseError::new(
                            "syntax error, unexpected IDENT after '.'",
                            self.pos,
                        ));
                    }

                    // Yq allows `.?` as an empty field name, but a space or
                    // newline between the dot and `?` is a lexer error.
                    if self.mode == ParserMode::Yq
                        && self.peek() == Some('?')
                        && self.input[dot_end..self.pos]
                            .bytes()
                            .any(|b| matches!(b, b' ' | b'\n'))
                    {
                        return Err(ParseError::new("unexpected '?' after whitespace", self.pos));
                    }

                    // Check for bracket after dot
                    if self.peek() == Some('[') {
                        let bracket_start = self.pos;
                        // #8048: the `.` before the bracket is yq's `.` operator itself.
                        let bracket = self.parse_index_bracket_with_optional(".")?;
                        // jq's grammar has `Term '.' '[' Exp ']'` and `Term '.' '[' ']'` but no
                        // slice after a dot (#5454): `[1,2,3].[1:]` is a syntax error there.
                        if self.mode == ParserMode::Jq && Self::bracket_is_slice(&bracket) {
                            return Err(ParseError::new(
                                "syntax error, unexpected ':'",
                                bracket_start,
                            ));
                        }
                        if yq {
                            segment = chain.len();
                        }
                        push_bracket_from(
                            &mut chain,
                            segment,
                            bracket,
                            yq,
                            &mut contexts,
                            &mut self.yq_key_context_seq,
                        );
                    } else {
                        let name = match self.parse_quoted_path_step()? {
                            Some(PathStep::Field(name)) => name,
                            Some(PathStep::Computed(key)) => {
                                // `.a."b\(0)"` is `.a | .["b\(0)"]` with the key read from the
                                // chain's input, as a bracket's is (#6053).
                                self.skip_ws();
                                let optional = self.at_postfix_question();
                                if optional {
                                    self.next();
                                }
                                if yq {
                                    segment = chain.len();
                                }
                                push_bracket_from(
                                    &mut chain,
                                    segment,
                                    Bracket::Dynamic { key, optional },
                                    yq,
                                    &mut contexts,
                                    &mut self.yq_key_context_seq,
                                );
                                dotted = true;
                                continue;
                            }
                            None => self.parse_field_ident()?,
                        };
                        let mut field_expr = self.field_or_wildcard(name);

                        let field_end = self.pos;
                        self.skip_ws();
                        if self.mode == ParserMode::Yq
                            && !self.jq_extensions
                            && self.peek() == Some('?')
                            && self.input[field_end..self.pos]
                                .bytes()
                                .any(|b| matches!(b, b' ' | b'\n'))
                        {
                            return Err(ParseError::new(
                                "unexpected '?' after whitespace",
                                self.pos,
                            ));
                        }
                        if self.at_postfix_question() {
                            self.next();
                            field_expr = Expr::Optional(Box::new(field_expr));
                        }

                        if yq {
                            segment = chain.len();
                        }
                        chain.push(field_expr);
                        dotted = true;
                    }
                }
                Some('[') => {
                    self.yq_parent_bracket |= matches!(
                        chain.as_slice(),
                        [Expr::Builtin(Builtin::Parent | Builtin::ParentN(_))]
                    );
                    if let (true, [call]) = (yq, chain.as_mut_slice()) {
                        yq_hide_bracketed_argument(call);
                    }
                    let bracket =
                        self.parse_index_bracket_with_optional(if dotted { "." } else { "" })?;
                    let bracket = self.keep_string_key_after_sum_or_merge(&chain, bracket);
                    match bracket {
                        Bracket::Static(bracket) if dotless && !yq_bracket_iterates(&bracket) => {
                            chain.push(Expr::yq_dotless_bracket_of(bracket));
                        }
                        bracket => {
                            let mark_dynamic =
                                dotless && matches!(bracket, Bracket::Dynamic { .. });
                            // Keep `dotless` across dynamic brackets and `[]` so chained dotless
                            // brackets like `$y[$i][0]` and `$y[][-5]` stay marked (#8933); only a
                            // `.` step or dynamic slice ends the dotless run.
                            if matches!(bracket, Bracket::DynamicSlice { .. }) {
                                dotless = false;
                            }
                            push_bracket_from(
                                &mut chain,
                                segment,
                                bracket,
                                yq,
                                &mut contexts,
                                &mut self.yq_key_context_seq,
                            );
                            if let Some(last) = mark_dynamic.then(|| chain.pop()).flatten() {
                                chain.push(Expr::yq_dotless_index_expr_of(last));
                            }
                        }
                    }
                }
                _ => break,
            }
        }

        if chain.len() == 1 {
            expr = chain.pop().unwrap();
        } else {
            expr = Expr::Pipe(chain.into());
        }
        // The first binding is the outermost: a later one's prefix may read it.
        for (var, first) in contexts.into_iter().rev() {
            expr = Expr::As {
                expr: Box::new(first),
                var,
                body: Box::new(expr),
            };
        }

        Ok(expr)
    }

    /// A multiplicative operand, or the unary-minus operand: a primary, and
    /// in jq mode the `as` binding a Term can start (#3397).
    ///
    /// jq's grammar makes `Term "as" Patterns '|' Exp` an `Exp` production,
    /// so an `as` binds only the Term right before it and its body runs to
    /// the end of the enclosing expression; whatever operator precedes the
    /// Term takes the whole binding as its right operand. Live against jq
    /// 1.7.1: `2 * 1 as $x | $x + 10` is `22` (`2 * (1 as $x | $x + 10)`),
    /// `[1 // 2 as $x | $x, 9]` is `[1]`, and `-1 as $i | ($i, 100)` is
    /// `-1, -100` with `$i` bound to `1`. yq binds the whole left expression
    /// instead (`2 * 1 as $x | $x + 10` is `12` in yq v4.53.3), which
    /// [`Self::parse_binding`] still does in yq mode.
    ///
    /// A non-Term before `as` is left alone, so `parse_binding`'s own
    /// `require_term_before_as` still rejects it (#3038: `-reduce (1,2) as
    /// $i (0; .+$i) as $z` is a jq syntax error).
    fn parse_operand(&mut self) -> Result<Expr, ParseError> {
        let term = self.parse_primary()?;
        self.bind_as_if_present(term, 0)
    }

    /// The `as` binding that follows `term`, if there is one, in jq mode
    /// (#3397) -- the one place a Term-level `as` is taken, shared by
    /// [`Self::parse_operand`], the unary-minus arm and the `catch` handler
    /// (`try E catch T as $v | B` scopes the binding inside the handler, as
    /// jq's grammar does).
    ///
    /// Declines, returning `term` untouched, in yq mode and after a non-Term
    /// (so [`Self::parse_binding`]'s `require_term_before_as` still rejects
    /// it, #3038). The caller has just parsed `term` with `parse_primary`,
    /// which ends by skipping whitespace, so the cursor is on the `as`.
    ///
    /// `credit` is how many `parse_primary` depth units the *caller* holds
    /// open around this call (1 for the unary-minus arm and the `catch`
    /// handler, which run inside their own primary; 0 for the operand loops).
    /// The binding's body is given them back: jq accepts, and this parser
    /// accepted before #3397, a chain of any length of `-T as $v | ...`,
    /// because the body used to be parsed from the binding loop rather than
    /// from inside a primary. They are restored on every exit.
    ///
    /// The body is an `Exp` that takes everything to its right that can
    /// extend it, so what still stands after it can only be a second
    /// non-associative operator -- `1 as $x | $x == 1 == 1`, which jq
    /// rejects. It is rejected here, because the operator ladder above would
    /// otherwise take the finished binding as *its* left operand and accept
    /// `(1 as $x | $x == 1) == 1`.
    fn bind_as_if_present(&mut self, term: Expr, credit: usize) -> Result<Expr, ParseError> {
        if self.mode != ParserMode::Jq || !self.last_primary_is_term || !self.matches_keyword("as")
        {
            return Ok(term);
        }
        self.consume_keyword("as");
        self.skip_ws();
        self.expr_depth -= credit;
        let bound = self.parse_as_pattern(term);
        self.expr_depth += credit;
        let bound = bound?;
        self.reject_non_associative_after_binding()?;
        // A binding is an `Exp`, not a Term: nothing may bind it again.
        self.last_primary_is_term = false;
        Ok(bound)
    }

    /// Reject a second comparison or assignment operator standing after a
    /// binding's body (see [`Self::bind_as_if_present`]).
    fn reject_non_associative_after_binding(&mut self) -> Result<(), ParseError> {
        self.skip_ws();
        match self.non_associative_operator_ahead() {
            Some(op) => Err(ParseError::new(
                format!("syntax error, unexpected '{op}' after a binding's body"),
                self.pos,
            )),
            None => Ok(()),
        }
    }

    /// The comparison or assignment operator at the cursor, if any -- the
    /// two operator classes jq declares non-associative. `|=` is not listed:
    /// the body's own pipe loop has already taken its `|` by the time this
    /// runs, so it can never be the operator left standing.
    fn non_associative_operator_ahead(&self) -> Option<&'static str> {
        let ahead = self.peek_str(3);
        [
            "//=", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "<", ">", "=",
        ]
        .into_iter()
        .find(|op| ahead.starts_with(op))
    }

    /// Whether the negation of the number literal just parsed scopes over
    /// what follows it, in jq mode (#3397): jq's `'-' Exp` reads `-1 as $i |
    /// B` as `-(1 as $i | B)` and `-2 * "ab"` as `-(2 * "ab")`, so the sign
    /// must not fold into the token. The unary-minus arm then binds the
    /// positive literal and absorbs the chain. A postfix `?` scopes too:
    /// `-2? * 3` is `-(2? * 3)`; so does a postfix `.name` or `.[...]` (`-1..e1`
    /// and `-1 .e1` index the number 1, #5615) and a postfix `[...]` (`-1[0]`,
    /// `-1.[]?` and `-1 [0]` are `-(1[0])`, #7497). Consumes nothing.
    ///
    /// An object value (`ExpD`, #3397) takes no `as`, no multiplicative chain and no `Exp '?'`,
    /// but its `'-' ExpD` still negates a whole Term: only a `.` or `[` postfix scopes there.
    fn negation_scopes_over_what_follows(&mut self) -> bool {
        // The byte right after the literal settles nearly every case.
        if matches!(self.peek(), None | Some(',' | ']' | ')' | '}' | ';' | '|')) {
            return false;
        }
        let start = self.pos;
        self.skip_ws();
        let peek2 = self.peek_str(2);
        let scopes = (!self.expd_operand
            && (self.matches_keyword("as") || self.at_postfix_question()))
            || match self.peek() {
                Some('.' | '[') => true,
                Some('*') => !self.expd_operand && peek2 != "*=",
                Some('%') => !self.expd_operand && peek2 != "%=",
                Some('/') => !self.expd_operand && peek2 != "//" && peek2 != "/=",
                _ => false,
            };
        self.pos = start;
        scopes
    }

    /// Parse multiplicative expressions: `expr * expr`, `expr / expr`, `expr % expr`
    fn parse_multiplicative(&mut self) -> Result<Expr, ParseError> {
        let left = self.parse_operand()?;
        self.parse_multiplicative_from(left)
    }

    /// [`Self::parse_multiplicative`]'s chain, continued from an operand
    /// already parsed -- the unary-minus arm's own entry (#3397), where jq's
    /// `'-' Exp` makes the negation cover the multiplicative chain that
    /// follows its operand.
    fn parse_multiplicative_from(&mut self, mut left: Expr) -> Result<Expr, ParseError> {
        // Each iteration wraps `left` in another node, so this chain's own
        // length is AST depth even though the loop never recurses (#1156).
        let mut chain_depth = 0usize;

        loop {
            self.skip_ws();
            // Check for compound assignment operators (*=, /=, %=) and don't consume them
            let peek2 = self.peek_str(2);
            if peek2 == "*=" || peek2 == "%=" {
                break;
            }
            // /= needs special handling since // is alternative
            if peek2.starts_with('/') && peek2 != "//" && peek2.ends_with('=') {
                break;
            }
            let op = match self.peek() {
                Some('*') => {
                    self.next(); // consume '*'
                                 // yq merge-flag suffixes (*+, *?, *n, *d, *c, combinable)
                                 // are only recognized in yq mode — real jq has no such
                                 // syntax, so jq mode leaves them for the next parse step
                                 // to reject, same as today.
                    let flags = if self.mode == ParserMode::Yq {
                        self.scan_merge_flags()
                    } else {
                        MergeFlags::default()
                    };
                    ArithOp::Mul(flags)
                }
                Some('/') => {
                    // Check it's not `//` (alternative operator)
                    if self.peek_str(2) == "//" {
                        break;
                    }
                    self.next();
                    ArithOp::Div
                }
                Some('%') => {
                    self.next();
                    ArithOp::Mod
                }
                _ => break,
            };
            self.skip_ws();
            let right = self.parse_operand()?;
            chain_depth += 1;
            self.check_chain_link(chain_depth)?;
            left = self.shadowed(Expr::Arithmetic {
                op,
                left: Box::new(left),
                right: Box::new(right),
                settle: ArithSettleMemo::default(),
            });
        }

        Ok(left)
    }

    /// Parse additive expressions: `expr + expr`, `expr - expr`
    fn parse_additive(&mut self) -> Result<Expr, ParseError> {
        if self.mode == ParserMode::Yq {
            return self.parse_yq_arithmetic();
        }
        let mut left = self.parse_multiplicative()?;
        // Each iteration wraps `left` in another node, so this chain's own
        // length is AST depth even though the loop never recurses (#1156).
        let mut chain_depth = 0usize;

        loop {
            self.skip_ws();
            // Check for compound assignment operators (+= or -=) and don't consume them
            let peek2 = self.peek_str(2);
            if peek2 == "+=" || peek2 == "-=" {
                break;
            }
            let op = match self.peek() {
                Some('+') => ArithOp::Add,
                Some('-') => {
                    // Make sure it's not a negative number (handled in primary)
                    ArithOp::Sub
                }
                _ => break,
            };
            self.next();
            self.skip_ws();
            let right = self.parse_multiplicative()?;
            chain_depth += 1;
            self.check_chain_link(chain_depth)?;
            left = self.shadowed(Expr::Arithmetic {
                op,
                left: Box::new(left),
                right: Box::new(right),
                settle: ArithSettleMemo::default(),
            });
        }

        Ok(left)
    }

    /// Consume the next link of yq's arithmetic level, if one follows: `+ - * / % //` (and `*`'s
    /// merge flags) and `*=` (precedence 42 in `operation.go` at v4.53.3, #8003). Not the
    /// precedence-40 or jq-only compound assignments (`+=`, `-=`, `/=`, `%=`, `//=`), which end the
    /// level.
    ///
    /// A `-` directly followed by a digit is no link (#7998): yq's lexer tries its number tokens
    /// (`-?\d+`, `-?\d+(\.\d+)`, `-?[1-9](\.\d+)?[Ee][-+]?\d+`) before `Subtract`, so it reads
    /// `1 -16`, `1-16` and `.a -1` as a value and a negative number side by side, which its tree
    /// builder refuses. A `-` before a space, `(`, `.` or another `-` is still a subtraction.
    #[inline(never)]
    fn take_yq_arithmetic_op(&mut self) -> Result<Option<YqArithLink>, ParseError> {
        self.skip_ws();
        self.yq_op_at = self.pos;
        let peek2 = self.peek_str(2);
        if matches!(peek2, "+=" | "-=" | "%=" | "/=") || self.peek_str(3) == "//=" {
            return Ok(None);
        }
        if peek2 == "*=" {
            self.next();
            self.next();
            let flags = self.scan_merge_flags();
            self.skip_ws();
            return Ok(Some(YqArithLink::MulAssign(flags)));
        }
        let Some(c) = self.peek() else {
            return Ok(None);
        };
        let link = match c {
            '+' => YqArithLink::Arith(ArithOp::Add),
            '-' if peek2.as_bytes().get(1).is_some_and(u8::is_ascii_digit) => {
                return Err(yq_adjacent_negative_number(self.input, self.pos));
            }
            '-' => YqArithLink::Arith(ArithOp::Sub),
            '%' => YqArithLink::Arith(ArithOp::Mod),
            '*' => {
                self.next();
                let flags = self.scan_merge_flags();
                self.skip_ws();
                return Ok(Some(YqArithLink::Arith(ArithOp::Mul(flags))));
            }
            '/' if peek2 == "//" => {
                self.next();
                self.next();
                self.skip_ws();
                return Ok(Some(YqArithLink::Alternative));
            }
            '/' => YqArithLink::Arith(ArithOp::Div),
            _ => return Ok(None),
        };
        self.next();
        self.skip_ws();
        Ok(Some(link))
    }

    /// yq mode: `+ - * / % // *=` are one precedence (42, `operation.go` v4.53.3) and a stack that
    /// pops only a strictly higher one, so a chain folds from the right: `2 * 3 + 4` is
    /// `2 * (3 + 4)`, `10 - 3 - 2` is `10 - (3 - 2)`, `1 // 2 == 2` is `(1 // 2) == 2` (#5630),
    /// and `.[0] *= .[1] = 5` is `(.[0] *= .[1]) = 5` (#8003). The chain is gathered in a loop and
    /// folded afterwards, so its length costs [`Self::check_expr_nesting`] and not stack.
    #[inline(never)]
    fn parse_yq_arithmetic(&mut self) -> Result<Expr, ParseError> {
        let first = self.parse_operand()?;
        self.parse_yq_arithmetic_from(first)
    }

    /// Continue yq's arithmetic level from an already-read `first` operand.
    #[inline(never)]
    fn parse_yq_arithmetic_from(&mut self, first: Expr) -> Result<Expr, ParseError> {
        let mut operands = vec![first];
        let mut links = Vec::new();
        let mut claimed = false;
        while let Some(link) = self.take_yq_arithmetic_op()? {
            if matches!(link, YqArithLink::MulAssign(_))
                && operands
                    .last()
                    .is_some_and(|left| left.key_node_prefix().is_some())
            {
                self.release_yq_minus_owner(claimed);
                return Err(ParseError::new(KEY_ASSIGN_OPERATORS, self.yq_op_at));
            }
            if let (YqArithLink::MulAssign(_), Some(left)) = (&link, operands.last()) {
                let operator = yq_operator_token(self.input, self.yq_op_at);
                self.refuse_bare_extremum_target(left, operator)?;
            }
            if links.is_empty() {
                claimed = self.claim_yq_minus_owner(YqMinusOwner::Token(self.yq_op_at));
            }
            if !matches!(link, YqArithLink::MulAssign(_)) {
                let last = operands.len() - 1;
                self.hoist_yq_traversal_onto(&mut operands[last], false)?;
            }
            links.push(link);
            self.check_expr_nesting(links.len())?;
            operands.push(self.parse_operand()?);
        }
        self.release_yq_minus_owner(claimed);
        let mut folded = operands.pop().unwrap_or(Expr::Identity);
        while let (Some(link), Some(left)) = (links.pop(), operands.pop()) {
            folded = match link {
                YqArithLink::Arith(op) => Expr::Arithmetic {
                    op,
                    left: Box::new(left),
                    right: Box::new(folded),
                    settle: ArithSettleMemo::default(),
                },
                YqArithLink::Alternative => Expr::Alternative(Box::new(left), Box::new(folded)),
                YqArithLink::MulAssign(flags) => self.shadowed_update_assignment(
                    self.compound_assign(AssignOp::Mul(flags), left, folded),
                ),
            };
        }
        Ok(folded)
    }

    /// Consume a comparison operator and the space after it, if one follows: `==`, `!=`, `<`,
    /// `<=`, `>`, `>=`. In yq mode the space before it may hold a CR or form feed (Go's `\s*`,
    /// see [`Self::skip_yq_space`]); the position is left after the ordinary space when no
    /// operator follows.
    #[inline(never)]
    fn take_comparison_op(&mut self) -> Option<CompareOp> {
        self.skip_ws();
        let before_space = self.pos;
        self.skip_yq_space();
        if !self.at_comparison_op() {
            self.pos = before_space;
        }

        let op = match self.peek_str(2) {
            "==" => CompareOp::Eq,
            "!=" => CompareOp::Ne,
            "<=" => CompareOp::Le,
            ">=" => CompareOp::Ge,
            s if s.starts_with('<') => CompareOp::Lt,
            s if s.starts_with('>') => CompareOp::Gt,
            _ => return None,
        };

        match op {
            CompareOp::Eq | CompareOp::Ne | CompareOp::Le | CompareOp::Ge => {
                self.next();
                self.next();
            }
            CompareOp::Lt | CompareOp::Gt => {
                self.next();
            }
        }
        self.skip_yq_space();
        self.skip_ws();
        Some(op)
    }

    /// Parse comparison expressions: `==`, `!=`, `<`, `<=`, `>`, `>=`
    ///
    /// jq's grammar gives them no associativity, so in jq mode one operator is parsed and a
    /// second is left to the caller, which refuses it. yq's shunting-yard pops only an operator
    /// of *strictly higher* precedence (`expression_postfix.go`, v4.53.3) and gives all six the
    /// same one (40, also the assignments'), so a chain folds from the right: `1 == 1 == true` is
    /// `1 == (1 == true)` (#5629). The chain is gathered in a loop and folded afterwards, so its
    /// length costs [`Self::check_expr_nesting`] and not stack.
    fn parse_comparison(&mut self) -> Result<Expr, ParseError> {
        let left = self.parse_additive()?;
        match self.take_comparison_op() {
            None => Ok(left),
            Some(op) => self.parse_comparison_rest(left, op),
        }
    }

    /// The part of [`Self::parse_comparison`] after `left op`: the right operand and, in yq mode,
    /// the rest of the chain. Kept out of line, and out of `parse_comparison`, so that frame --
    /// which every nested expression recurses through -- is smaller than it was before the chain
    /// existed: a deep-`def` test sits within 3% of the default 2 MiB test stack in a debug build
    /// and a larger frame overflowed it on Linux ARM64 in CI (#5629). The chain's own locals live
    /// in [`Self::fold_yq_comparison_chain`] for the same reason.
    #[inline(never)]
    fn parse_comparison_rest(&mut self, mut left: Expr, op: CompareOp) -> Result<Expr, ParseError> {
        if self.mode == ParserMode::Yq {
            self.hoist_yq_traversal_onto(&mut left, true)?;
        }
        let right = self.parse_additive()?;
        if self.mode == ParserMode::Yq {
            return self.fold_yq_comparison_chain(left, op, right);
        }
        Ok(self.shadowed(Expr::Compare {
            op,
            left: Box::new(left),
            right: Box::new(right),
        }))
    }

    /// yq mode: `left op right` is read; gather the operators that follow and fold the chain
    /// from the right.
    #[inline(never)]
    fn fold_yq_comparison_chain(
        &mut self,
        left: Expr,
        op: CompareOp,
        right: Expr,
    ) -> Result<Expr, ParseError> {
        let mut operands = vec![left, right];
        let mut ops = vec![op];
        while let Some(op) = self.take_comparison_op() {
            ops.push(op);
            self.check_expr_nesting(ops.len())?;
            let last = operands.len() - 1;
            self.hoist_yq_traversal_onto(&mut operands[last], true)?;
            operands.push(self.parse_additive()?);
        }
        let mut folded = operands.pop().unwrap_or(Expr::Identity);
        while let (Some(op), Some(left)) = (ops.pop(), operands.pop()) {
            folded = Expr::Compare {
                op,
                left: Box::new(left),
                right: Box::new(folded),
            };
        }
        Ok(folded)
    }

    /// Parse `and` expressions: `expr and expr`
    ///
    /// **jq mode only.** Real yq ranks `and`/`or` (`operation.go`'s
    /// `Precedence: 20`, v4.53.3) *below* `|` (30), so in `Yq` mode the level
    /// sits above the pipe chain in [`Self::parse_yq_boolean_expr`] instead
    /// and this one must leave the keyword alone -- otherwise the inner level
    /// would swallow it first and the outer one would never see it (#2506).
    fn parse_and(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_comparison()?;
        if self.mode == ParserMode::Yq {
            return Ok(left);
        }
        // Each iteration wraps `left` in another node, so this chain's own
        // length is AST depth even though the loop never recurses (#1156).
        let mut chain_depth = 0usize;

        loop {
            self.skip_ws();
            if !self.matches_keyword("and") {
                break;
            }
            self.consume_keyword("and");
            self.skip_ws();
            let right = self.parse_comparison()?;
            chain_depth += 1;
            self.check_chain_link(chain_depth)?;
            left = Expr::And(Box::new(left), Box::new(right));
        }

        Ok(left)
    }

    /// Parse `or` expressions: `expr or expr`
    ///
    /// **jq mode only**, for the reason [`Self::parse_and`] documents: yq puts
    /// `or` at the same precedence as `and`, both below `|` (#2506).
    fn parse_or(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_and()?;
        if self.mode == ParserMode::Yq {
            return Ok(left);
        }
        // Each iteration wraps `left` in another node, so this chain's own
        // length is AST depth even though the loop never recurses (#1156).
        let mut chain_depth = 0usize;

        loop {
            self.skip_ws();
            if !self.matches_keyword("or") {
                break;
            }
            self.consume_keyword("or");
            self.skip_ws();
            let right = self.parse_and()?;
            chain_depth += 1;
            self.check_chain_link(chain_depth)?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }

        Ok(left)
    }

    /// Parse alternative expressions: `expr // expr`
    fn parse_alternative(&mut self) -> Result<Expr, ParseError> {
        let left = self.parse_or()?;
        self.parse_alternative_chain(left, Self::parse_or)
    }

    /// The `// operand` links after `left`, each operand parsed by `operand` (the level one
    /// binds tighter than `//`: [`Self::parse_or`] in yq's order, the assignment level in jq's,
    /// [`Self::parse_assignment`]). `//=` is not a link: it is an assignment operator.
    fn parse_alternative_chain(
        &mut self,
        mut left: Expr,
        operand: fn(&mut Self) -> Result<Expr, ParseError>,
    ) -> Result<Expr, ParseError> {
        // Each iteration wraps `left` in another node, so this chain's own
        // length is AST depth even though the loop never recurses (#1156).
        let mut chain_depth = 0usize;

        loop {
            self.skip_ws();
            // Check for // but not //= (alternative assignment)
            if self.peek_str(3) == "//=" || self.peek_str(2) != "//" {
                break;
            }
            self.next();
            self.next();
            self.skip_ws();
            let right = operand(self)?;
            chain_depth += 1;
            self.check_chain_link(chain_depth)?;
            left = Expr::Alternative(Box::new(left), Box::new(right));
        }

        Ok(left)
    }

    /// Whether `slot` is spelled in the parser's mode: `alias =` is yq's (#5483), and in jq mode the
    /// word stays whatever it was before (an error, `alias` being no jq builtin).
    fn meta_slot_in_mode(&self, slot: MetaSlot) -> bool {
        slot != MetaSlot::Alias || self.mode == ParserMode::Yq
    }

    /// yq metadata-assignment grammar (#798): `PATH <slot> = value` /
    /// `PATH <slot> |= filter`, e.g. `.a style = "flow"`. Distinct production
    /// from both dotted-field access (`.a.style` parses as three chained
    /// `Field`s, not "style of `.a`") and the pipe GET-form (`.a | style`) --
    /// real yq's own lexer treats these seven keywords as op tokens whose
    /// following `=`/`|=` selects the assign variant (live-verified against
    /// pinned yq v4.53.3, and confirmed there is no other valid continuation
    /// for a bare metadata keyword once a path expression precedes it).
    ///
    /// Called only after `left` (the PATH) has already been parsed, so a
    /// match here means the cursor sits right before the keyword. `left`
    /// moves in and, on `Err`, straight back out unchanged -- see the call
    /// site's own comment on why this returns a single `Expr` either way
    /// rather than a separate tuple alongside it. Restores position (but not
    /// `left`'s ownership path) if the keyword isn't followed by `=`/`|=` --
    /// there's no other production for it here, so the caller falls through
    /// to the ordinary operator checks and any leftover keyword surfaces as
    /// a normal parse error.
    fn try_parse_meta_op(&mut self, left: Expr) -> Result<Result<Expr, Expr>, ParseError> {
        if matches!(self.peek_str(2), "|=" | "+=" | "-=")
            || (self.peek() == Some('=') && self.peek_str(2) != "==")
        {
            self.refuse_bare_extremum_target(&left, yq_operator_token(self.input, self.pos))?;
        }
        let Some(&(keyword, slot, forty_op)) = META_OP_KEYWORDS
            .iter()
            .find(|(kw, slot, _)| self.matches_keyword(kw) && self.meta_slot_in_mode(*slot))
        else {
            return Ok(Err(left));
        };

        let saved_pos = self.pos;
        self.consume_keyword(keyword);
        if keyword == "comments" {
            self.skip_yq_space();
        }
        self.skip_ws();

        let is_update = if self.peek_str(2) == "|=" {
            self.next(); // |
            self.next(); // =
            true
        } else if self.peek() == Some('=') && self.peek_str(2) != "==" {
            self.next(); // =
            false
        } else {
            self.pos = saved_pos;
            return Ok(Err(left));
        };
        self.refuse_bare_extremum_target(&left, keyword)?;

        self.skip_ws();
        let claimed = self.claim_yq_minus_owner(YqMinusOwner::Named(keyword));
        let value = self.parse_yq_forty_group_operand();
        self.release_yq_minus_owner(claimed);
        let value = value?;
        self.yq_forty_op = Some(forty_op);
        let target = Self::fold_sum_or_merge_key(left, false);
        if self.yq_forty_saw_as {
            // #8003: `eval_meta_assign` ignores a `MetaAssign`'s RHS on non-plain-write routes
            // (and `yq_runner` refuses `tag =` when piped), so lower directly when the RHS
            // contains a nested precedence-40 `as` binding. Evaluation order matches yq v4.53.3:
            // - all 8 `|=` variants evaluate LHS per-node before RHS (`select(false)` skips RHS);
            // - comment `=` (`line_comment`/`head_comment`/`foot_comment`/`comments`) evaluates
            //   LHS before RHS, running RHS even when LHS is empty;
            // - non-comment `=` (`tag`/`style`/`anchor`/`alias`) evaluates RHS before LHS.
            if is_update {
                return Ok(Ok(Expr::Update {
                    path: Box::new(target),
                    filter: Box::new(value),
                }));
            }
            let eval_target = Expr::pipe(vec![target, Expr::Builtin(Builtin::Empty)]);
            let ordered = if forty_op == YqFortyOp::AssignComment {
                vec![eval_target, value]
            } else {
                vec![value, eval_target]
            };
            return Ok(Ok(Expr::comma(ordered)));
        }
        Ok(Ok(Expr::MetaAssign {
            target: Box::new(target),
            slot,
            value: Box::new(value),
            is_update,
        }))
    }

    /// Refuse a write to `min` or `max` without parentheses (#10264). yq counts it as no operand, so
    /// `min = 9` is this error there, and `.b | min = 9` writes to `.b` itself, never to the item
    /// that `.b | (min) = 9` writes to.
    #[inline(never)]
    fn refuse_bare_extremum_target(&self, target: &Expr, operator: &str) -> Result<(), ParseError> {
        if !matches!(target, Expr::Builtin(Builtin::Min | Builtin::Max)) {
            return Ok(());
        }
        Err(ParseError::new(
            format!("'{operator}' expects 2 args but there is 1"),
            self.pos,
        ))
    }

    /// yq mode (#10279): whether the operand about to be parsed is a metadata keyword followed by `=`
    /// or `|=`, which yq's lexer reads as an assignment operator. One with a target before it is
    /// taken by [`Self::try_parse_meta_op`], so here it has none. `tag()=` and `(tag)=` are
    /// assignments to an ordinary term in yq, and a name the program defines is a call.
    #[inline(never)]
    fn at_yq_dangling_meta_assign(&mut self) -> bool {
        self.mode == ParserMode::Yq
            && self.peeks_meta_op_keyword_then_assign()
            && !self.shadowable_defs.contains(self.ident_text_at(self.pos))
    }

    /// The refusal for [`Self::at_yq_dangling_meta_assign`]. Raised while parsing, as in yq: the
    /// evaluator's own check never runs over an empty stream, where `-i` emptied the file.
    #[cold]
    #[inline(never)]
    fn refuse_yq_dangling_meta_assign(&self) -> Result<Expr, ParseError> {
        Err(yq_dangling_meta_assign(
            self.input,
            self.yq_minus_owner,
            self.pos,
        ))
    }

    /// Non-consuming lookahead used by the leading-`.` handler in
    /// `parse_primary_inner` (#798): does the current position start with
    /// one of [`META_OP_KEYWORDS`], immediately followed (after
    /// whitespace/comments) by `=` or `|=`? Saves and restores `self.pos`
    /// rather than duplicating `skip_ws`'s whitespace/comment rules.
    fn peeks_meta_op_keyword_then_assign(&mut self) -> bool {
        let Some(&(keyword, _, _)) = META_OP_KEYWORDS
            .iter()
            .find(|(kw, slot, _)| self.matches_keyword(kw) && self.meta_slot_in_mode(*slot))
        else {
            return false;
        };
        let saved_pos = self.pos;
        self.consume_keyword(keyword);
        if keyword == "comments" {
            self.skip_yq_space();
        }
        self.skip_ws();
        let matched =
            self.peek_str(2) == "|=" || (self.peek() == Some('=') && self.peek_str(2) != "==");
        self.pos = saved_pos;
        matched
    }

    /// The level between `,` and the assignment operators, which the two reference tools rank
    /// the opposite way round (ADR-0018 rule 2: mode decides, #5293).
    ///
    /// **jq** declares `%right "//"` before `%nonassoc '=' SETPIPE ...` in `parser.y`, so `//` is
    /// the *looser* of the two: `.b = .a // "d"` is `(.b = .a) // "d"`, and an assignment's two
    /// sides stop before a `//`. **yq** gives `//` precedence 42 and `=` 40
    /// (`pkg/yqlib/operation.go`, v4.53.3), so there `//` is tighter and `.b = .a // "d"` is
    /// `.b = (.a // "d")`.
    fn parse_assignment(&mut self) -> Result<Expr, ParseError> {
        if self.mode != ParserMode::Jq {
            return self.parse_assignment_level();
        }
        let left = self.parse_assignment_level()?;
        self.parse_alternative_chain(left, Self::parse_assignment_level)
    }

    /// An operand of an assignment operator, or its left side: in jq mode everything tighter than
    /// `//`, which ends it ([`Self::parse_assignment`]); in yq mode the rest of the precedence-40
    /// group.
    fn parse_assignment_operand(&mut self) -> Result<Expr, ParseError> {
        self.parse_assignment_operand_with_as(true)
    }

    /// [`Self::parse_assignment_operand`] with `track_as`: true for yq's own precedence-40
    /// operators and false for jq-only `--jq-extensions` operators (`//=`, `/=`, `%=`) that do
    /// not exist in yq's precedence table (#8003). Single helper so `parse_assignment_level`'s
    /// compound-assignment branch keeps one `?` slot (#6981).
    fn parse_assignment_operand_with_as(&mut self, track_as: bool) -> Result<Expr, ParseError> {
        if self.mode == ParserMode::Jq {
            self.parse_or()
        } else {
            let start = self.pos;
            let value = self.parse_yq_forty_group_operand_inner(track_as);
            if value.is_ok() {
                self.settle_yq_min_max_value(start);
            }
            value
        }
    }

    /// yq mode: the right side of an assignment or comparison is the rest of the precedence-40
    /// group (`= |= += -= == < ... as`, which fold from the right, #5630, #8003), so it recurses
    /// into [`Self::parse_assignment_level`]. Charged against the nesting limit like any nested
    /// expression, and kept out of line so the recursive frame stays small.
    ///
    /// Each step is charged [`YQ_FORTY_GROUP_WEIGHT`] levels, not one: unlike the arithmetic and
    /// `and`/`or` chains this one is a real recursion through the large
    /// [`Self::parse_assignment_level`] frame, and a debug build's 2 MiB test stack overflowed on
    /// a 5,000-link `==` chain at the plain limit (ARM64 CI, #5630). A chain of more than
    /// `MAX_EXPR_DEPTH / YQ_FORTY_GROUP_WEIGHT` comparisons or assignments is a parse error.
    fn parse_yq_forty_group_operand(&mut self) -> Result<Expr, ParseError> {
        self.parse_yq_forty_group_operand_inner(true)
    }

    #[inline(never)]
    fn parse_yq_forty_group_operand_inner(&mut self, track_as: bool) -> Result<Expr, ParseError> {
        self.check_expr_nesting(YQ_FORTY_GROUP_WEIGHT)?;
        let claimed = self.claim_yq_minus_owner(YqMinusOwner::Token(self.yq_op_at));
        let prev_in_rhs = core::mem::replace(&mut self.in_yq_forty_rhs, track_as);
        self.expr_depth += YQ_FORTY_GROUP_WEIGHT;
        let result = self.parse_assignment_level();
        self.expr_depth -= YQ_FORTY_GROUP_WEIGHT;
        self.in_yq_forty_rhs = prev_in_rhs;
        self.release_yq_minus_owner(claimed);
        result
    }

    /// The left side of an assignment or comparison: everything tighter than the precedence-40
    /// group. In yq mode that is the arithmetic level (which holds `//` and `*=`); in jq mode
    /// everything tighter than `//` ([`Self::parse_assignment`]).
    fn parse_assignment_target(&mut self) -> Result<Expr, ParseError> {
        if self.mode == ParserMode::Jq {
            self.parse_or()
        } else {
            let prev_in_rhs = core::mem::replace(&mut self.in_yq_forty_rhs, false);
            let result = self.parse_yq_arithmetic();
            self.in_yq_forty_rhs = prev_in_rhs;
            result
        }
    }

    /// yq mode: `left op ...` where `op` is a comparison. The comparisons share precedence 40 with
    /// the assignments and fold from the right, so the right side is the rest of the group.
    #[inline(never)]
    fn parse_yq_comparison_tail(
        &mut self,
        mut left: Expr,
        op: CompareOp,
    ) -> Result<Expr, ParseError> {
        self.hoist_yq_traversal_onto(&mut left, true)?;
        let right = self.parse_yq_forty_group_operand()?;
        self.yq_forty_op = Some(YqFortyOp::from_compare_op(op));
        Ok(Expr::Compare {
            op,
            left: Box::new(left),
            right: Box::new(right),
        })
    }

    /// yq mode (#8003): `as` inside the right side of a precedence-40 operator (`=`, `|=`, `+=`,
    /// `-=`, `==`, `!=`, `<`/`<=`/`>`/`>=`, or a metadata assignment). Because `as` shares
    /// precedence 40 and associates to the right, `A = B as $x ...` parses as `A = (B as $x)`.
    /// Evaluated outside a direct `|` or `ireduce` parent, yq's `assignVariableOperator`
    /// immediately raises `must use variable with a pipe, e.g. \`exp as $x | ...\`` without
    /// evaluating `B`. If `ireduce` follows the enclosing precedence-40 expression,
    /// [`Self::parse_binding`] discards this error and raises `reduce`'s own non-variable-LHS
    /// error instead.
    #[cold]
    #[inline(never)]
    fn parse_yq_nested_as_in_forty_rhs(&mut self, left: Expr) -> Result<Expr, ParseError> {
        self.consume_keyword("as");
        self.skip_ws();
        let claimed = self.claim_yq_minus_owner(YqMinusOwner::Named("as"));
        let rhs = self.parse_yq_forty_group_operand();
        self.release_yq_minus_owner(claimed);
        let rhs = rhs?;
        self.yq_forty_saw_as = true;
        Ok(yq_error_with_discarded(
            YQ_AS_NEEDS_PIPE_ERROR,
            Expr::comma(vec![left, rhs]),
        ))
    }

    /// The path step a key kept by [`Self::keep_string_key_after_sum_or_merge`] was before it was
    /// kept: a string is the field, and a whole number is what [`Self::fold_index_key`] makes of
    /// it, spelling and range included. `None` for any other key.
    fn path_step_of_kept_key(key: &Expr) -> Option<Expr> {
        match key {
            Expr::Literal(Literal::String(name)) => Some(Expr::Field(name.to_string())),
            Expr::Literal(Literal::Int(idx)) => Some(Expr::Index {
                idx: *idx,
                key: None,
            }),
            Expr::Literal(Literal::Float(f))
                if f.fract() == 0.0 && *f >= i64::MIN as f64 && *f < i64::MAX as f64 =>
            {
                Some(Expr::Index {
                    idx: *f as i64,
                    key: Some(NumberKey::Float(*f)),
                })
            }
            // A spelled integer (`0x1`, `01`, #7999) folds to its value too: the write through
            // the sum is the no-op it is in yq whichever key it names, and a computed key here
            // would read as a path expression that is not one.
            Expr::Literal(Literal::NumberLiteral(..)) => Self::fold_index_key(key),
            _ => None,
        }
    }

    /// [`Self::keep_string_key_after_sum_or_merge`] undone for an assignment's target: a write
    /// through `(A + B)["k"]` is the no-op it always was (#4361), and the kept computed key would
    /// read as a path expression that is not one. The key is the head of the target, bare or as
    /// the first stage of a longer path (`(A + B)["k"].x`, `(A + B)["k"][0]`). When `mark_dotless`
    /// is set (#9369), the folded step keeps [`Expr::yq_dotless_bracket_of`] so updates tell the
    /// bracket form (`(.m + {"a": 5})["zz"]`, which reads nothing in yq) from the dot form
    /// (`(.m + {"a": 5}).zz`, which reads `null`).
    fn fold_sum_or_merge_key(left: Expr, mark_dotless: bool) -> Expr {
        match left {
            Expr::IndexExpr { target, key } if target.is_sum_or_merge() => {
                match Self::path_step_of_kept_key(&key) {
                    Some(step) => Expr::pipe(vec![
                        *target,
                        if mark_dotless {
                            Expr::yq_dotless_bracket_of(step)
                        } else {
                            step
                        },
                    ]),
                    None => Expr::IndexExpr { target, key },
                }
            }
            Expr::Pipe(stages) if stages.len() > 1 => {
                let mut folded = stages.to_vec();
                let head = folded.remove(0);
                folded.insert(0, Self::fold_sum_or_merge_key(head, mark_dotless));
                Expr::pipe(folded)
            }
            Expr::Paren(inner) => {
                Expr::Paren(Box::new(Self::fold_sum_or_merge_key(*inner, mark_dotless)))
            }
            Expr::Comma(items) => Expr::Comma(
                items
                    .into_iter()
                    .map(|item| Self::fold_sum_or_merge_key(item, mark_dotless))
                    .collect(),
            ),
            other => other,
        }
    }

    /// What yq mode refuses about a compound assignment `left OP= ...`, called with the cursor on
    /// the operator (before it is consumed), so it reads the operator off the parser itself.
    ///
    /// The recursive assignment parser makes one fallible call per operator branch and passes it
    /// nothing: every extra argument, local or `?` there is a slot in a frame that deeply nested
    /// `def`s multiply (`write_shape_gate_is_not_exponential_in_def_nesting_2091` runs 41 levels in
    /// a 2 MiB test thread, and two added `?` calls overflowed it on Linux ARM64 and under
    /// coverage instrumentation, #6981).
    ///
    /// - `/=`, `%=` and `//=` are jq's: yq has no such operator and reads `/`, `%` or `//` with a
    ///   missing operand (`'/' expects 2 args but there is 1`), so without `--jq-extensions` they
    ///   are refused as a jq-only builtin is (#6981). `+=`, `-=`, `*=` and `|=` are yq's own.
    /// - An operator assignment (`+=`, `-=`, `*=`, `//=`, ...) to a `(PATH | key)` target is
    ///   refused out loud, as a silent no-op was the answer before key writes existed (#6089).
    ///   `=` and `|=` rename the key ([`Self::assign_or_rename_key`]). `+=` is left to
    ///   [`Self::finish_compound_assign`], which needs the right side (#8132).
    fn refuse_operator_assign(&self, left: &Expr) -> Result<(), ParseError> {
        let op = match (self.peek_str(3), self.peek_str(2)) {
            ("//=", _) => "//=",
            (_, "/=") => "/=",
            (_, "%=") => "%=",
            _ => "",
        };
        if !op.is_empty() {
            self.reject_unless_jq_extensions_surface(op, self.pos, "operators")?;
        }
        if self.mode == ParserMode::Yq
            && self.peek_str(2) != "+="
            && left.key_node_prefix().is_some()
        {
            return Err(ParseError::new(KEY_ASSIGN_OPERATORS, self.pos));
        }
        Ok(())
    }

    /// The node of `left op= value`, out of line for the sake of the recursive frame. In yq mode
    /// `(PATH | key) += "STR"` renames the key as `(PATH | key) |= . + "STR"` does (#8132); any
    /// other right side is refused, a number among them since `|=` reads a `true` or float-summed
    /// key otherwise than yq does.
    #[inline(never)]
    fn finish_compound_assign(
        &self,
        op: AssignOp,
        left: Expr,
        value: Expr,
    ) -> Result<Expr, ParseError> {
        if self.mode == ParserMode::Yq && op == AssignOp::Add && left.key_node_prefix().is_some() {
            if !is_string_literal(&value) {
                return Err(ParseError::new(KEY_ASSIGN_OPERATORS, self.pos));
            }
            return Ok(self.finish_update(left, plus_operand(value)));
        }
        Ok(self.shadowed_update_assignment(self.compound_assign(op, left, value)))
    }

    /// The `=` / `|=` node for `left`: in yq mode a target spelled `(PATH | key)` renames the key of
    /// the member `PATH` names (#6089), and is a [`Expr::MetaAssign`] of [`MetaSlot::KeyName`]; any
    /// other target is an ordinary [`Expr::Assign`] / [`Expr::Update`]. Out of line so the recursive
    /// assignment parser keeps one `Expr`-sized local.
    fn assign_or_rename_key(&self, left: Expr, mut value: Expr, is_update: bool) -> Expr {
        let target = Self::fold_sum_or_merge_key(left, self.mode == ParserMode::Yq);
        if self.mode == ParserMode::Yq && target.key_node_prefix().is_some() {
            return Expr::MetaAssign {
                target: Box::new(target),
                slot: MetaSlot::KeyName,
                value: Box::new(value),
                is_update,
            };
        }
        if self.mode == ParserMode::Yq {
            yq_count_setpath_nodes(&mut value, is_update);
        }
        let build = |path: Expr, value: Expr| {
            if is_update {
                Expr::Update {
                    path: Box::new(path),
                    filter: Box::new(value),
                }
            } else {
                Expr::Assign {
                    path: Box::new(path),
                    value: Box::new(value),
                }
            }
        };
        match (self.mode == ParserMode::Yq)
            .then(|| yq_alternative_target(&target))
            .flatten()
        {
            Some((writes, target)) => Expr::pipe(vec![writes, build(target, value)]),
            None => build(target, value),
        }
    }

    /// An `op=` update of `left` (`+=`, `*=`, ...), with yq's update-or-create idiom read as yq does
    /// (#7068).
    fn compound_assign(&self, op: AssignOp, left: Expr, mut value: Expr) -> Expr {
        if self.mode == ParserMode::Yq {
            yq_count_setpath_nodes(&mut value, false);
        }
        let target = Self::fold_sum_or_merge_key(left, self.mode == ParserMode::Yq);
        let build = |path: Expr| Expr::CompoundAssign {
            op,
            path: Box::new(path),
            value: Box::new(value),
        };
        match (self.mode == ParserMode::Yq)
            .then(|| yq_alternative_target(&target))
            .flatten()
        {
            Some((writes, target)) => Expr::pipe(vec![writes, build(target)]),
            None => build(target),
        }
    }

    /// The `LHS |= BODY` expression of [`Self::parse_assignment_level`], out of line so that its frame,
    /// which every level of nesting of the grammar pays, does not hold what this needs (the same
    /// reason as `try_parse_meta_op`'s). In yq mode a body that assigns metadata is a stage of the
    /// filter (#7069, [`with_meta_stages`]), and a comma in the body is read as `with` reads it
    /// (#6854).
    #[inline(never)]
    fn finish_update(&self, left: Expr, filter: Expr) -> Expr {
        let filter = if self.mode == ParserMode::Yq {
            if let Some(stages) = with_meta_stages(&left, &filter, false, self.metadata_by_select)
                .or_else(|| with_key_rename_stages(&left, &filter, false, self.own_key_writes))
            {
                return stages;
            }
            let filter = settle_dels(&filter).body.unwrap_or(filter);
            let filter = update_body_effect(&filter).unwrap_or(filter);
            // #9506: `with_update_effect` strips `Expr::Paren` from a `with` body, so wrapping
            // an unparenthesized write body of `|=` lets `eval_update_impl` tell `|=`
            // (last-to-first targets, #8209) from `with` (first-to-last).
            if matches!(
                filter,
                Expr::Assign { .. }
                    | Expr::Update { .. }
                    | Expr::CompoundAssign { .. }
                    | Expr::AlternativeAssign { .. }
                    | Expr::Builtin(
                        Builtin::SetPath(..)
                            | Builtin::Del(_)
                            | Builtin::DelPaths(_)
                            | Builtin::MapValues(_)
                            | Builtin::SortKeys(_)
                    )
            ) {
                Expr::Paren(Box::new(filter))
            } else {
                filter
            }
        } else {
            filter
        };
        self.assign_or_rename_key(left, filter, true)
    }

    /// Parse assignment expressions: `path = value`, `path |= filter`, `path += value`, etc.
    /// Assignment has higher precedence than pipe; against `//` see [`Self::parse_assignment`].
    fn parse_assignment_level(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_assignment_target()?;
        self.yq_forty_op = None;
        self.yq_forty_saw_as = false;
        self.skip_ws();

        // yq metadata-assignment grammar (#798) -- must be tried before the
        // operator checks below, since none of them can follow `left`
        // directly here: there's always a keyword token in between. `left`
        // moves into and (on a non-match) straight back out of
        // `try_parse_meta_op` as a single `Expr`, rather than this function
        // holding it *and* a separately-destructured `(MetaSlot, bool,
        // Expr)` triple at once -- `Expr` is a large enum (96 bytes), and
        // `parse_assignment` sits in the same recursive-descent chain
        // `MAX_EXPR_DEPTH`'s stack-overflow regression test pins to an 8 MiB
        // budget (`test_expr_depth_limit_returns_parse_error_not_overflow_1156`,
        // debug build): the wider tuple briefly pushed a 257-level parens
        // chain (`MAX_EXPR_DEPTH + 10`) over that budget even though jq mode
        // never takes this branch at all, since an unoptimized build still
        // reserves the frame slot for every local a function can lexically
        // reach. One `Expr`-sized local here keeps this branch's cost in
        // line with the pre-existing `=`/`|=`/compound-assign branches
        // below, each of which already holds exactly one.
        if self.mode == ParserMode::Yq {
            left = match self.try_parse_meta_op(left)? {
                Ok(meta) => return Ok(meta),
                Err(left) => left,
            };
        }

        // #9093: `style()="x"` assigns to a term yq reads as no path, not to the getter.
        if self.mode == ParserMode::Yq
            && self.at_assignment_operator()
            && self.is_getter_written_with_parens(&left)
        {
            left = yq_metadata_with_parens(left);
        }

        // Check for assignment operators
        self.yq_op_at = self.pos;
        let peek2 = self.peek_str(2);
        let peek3 = self.peek_str(3);

        // Check for |= (update)
        if peek2 == "|=" {
            self.next(); // |
            self.next(); // =
            self.skip_ws();
            let filter = self.parse_assignment_operand()?;
            if self.mode == ParserMode::Yq {
                self.yq_forty_op = Some(YqFortyOp::Assign);
            }
            return Ok(self.shadowed(self.finish_update(left, filter)));
        }

        // Check for //= (alternative assignment)
        if peek3 == "//=" {
            self.refuse_operator_assign(&left)?;
            self.next(); // /
            self.next(); // /
            self.next(); // =
            self.skip_ws();
            let value = self.parse_assignment_operand_with_as(false)?;
            self.yq_forty_op = None;
            self.yq_forty_saw_as = false;
            return Ok(self.shadowed_update_assignment(Expr::AlternativeAssign {
                path: Box::new(Self::fold_sum_or_merge_key(left, false)),
                value: Box::new(value),
            }));
        }

        // Check for *= (multiply assignment; jq mode only — in yq mode `*=` is
        // already taken at precedence 42 in `parse_yq_arithmetic`, #8003).
        if peek2 == "*=" {
            self.next(); // *
            self.next(); // =
            self.skip_ws();
            let value = self.parse_assignment_operand()?;
            return Ok(self.shadowed_update_assignment(self.compound_assign(
                AssignOp::Mul(MergeFlags::default()),
                left,
                value,
            )));
        }

        // Check for compound assignments: +=, -=, /=, %=
        if peek2.len() == 2 && peek2.ends_with('=') {
            let op_char = peek2.chars().next().unwrap();
            let assign_op = match op_char {
                '+' => Some(AssignOp::Add),
                '-' => Some(AssignOp::Sub),
                '/' => Some(AssignOp::Div),
                '%' => Some(AssignOp::Mod),
                _ => None,
            };

            if let Some(op) = assign_op {
                self.refuse_operator_assign(&left)?;
                self.next(); // op char
                self.next(); // =
                self.skip_ws();
                let forty_op = match op {
                    AssignOp::Add => Some(YqFortyOp::AddAssign),
                    AssignOp::Sub => Some(YqFortyOp::SubtractAssign),
                    _ => None,
                };
                let value = self.parse_assignment_operand_with_as(forty_op.is_some())?;
                if self.mode == ParserMode::Yq {
                    self.yq_forty_op = forty_op;
                    if forty_op.is_none() {
                        self.yq_forty_saw_as = false;
                    }
                }
                return self.finish_compound_assign(op, left, value);
            }
        }

        // Check for simple assignment: =
        // But be careful not to match == (comparison)
        if self.peek() == Some('=') && self.peek_str(2) != "==" {
            self.next(); // =
            self.skip_ws();
            let value = self.parse_assignment_operand()?;
            if self.mode == ParserMode::Yq {
                self.yq_forty_op = Some(YqFortyOp::Assign);
            }
            return Ok(self.shadowed(self.assign_or_rename_key(left, value, false)));
        }

        if self.mode == ParserMode::Yq {
            if let Some(op) = self.take_comparison_op() {
                return self.parse_yq_comparison_tail(left, op);
            }
            if self.in_yq_forty_rhs && self.matches_keyword("as") {
                return self.parse_yq_nested_as_in_forty_rhs(left);
            }
        }

        Ok(left)
    }

    /// Parse a complete expression — jq's `Exp`, and this grammar's entry point.
    ///
    /// **The relative precedence of `|` and `,` is mode-dependent**, because the
    /// two reference tools rank them the opposite way round (ADR-0018 rule 2:
    /// mode decides, never the input format). In jq mode the order below `Exp`
    /// is, loosest first:
    ///
    /// ```text
    /// parse_expr        Exp   := parse_pipe_expr
    /// parse_pipe_expr         := parse_comma_expr    ( '|' parse_comma_expr    )*
    /// parse_comma_expr        := parse_binding       ( ',' parse_binding       )*
    /// parse_binding           := parse_assignment [ "as" Patterns '|' parse_expr ]
    /// parse_obj_val     ExpD  := parse_binding       ( '|' parse_binding       )*
    /// ```
    ///
    /// The `parse_binding` line is what yq mode does, and what jq mode does
    /// for a non-Term (which it rejects). In jq mode a Term-level `as` is
    /// taken lower down, by [`Self::bind_as_if_present`] from
    /// `parse_operand`, so it binds only the Term before it (#3397).
    ///
    /// `|` is the *loosest* operator and `,` binds tighter, matching jq's
    /// `parser.y`, which declares `%right '|'` before `%left ','`. Having these
    /// the wrong way round made `1,2,3 | . * 2` mean `1, 2, (3 | . * 2)` and
    /// print `1 2 6` instead of `2 4 6` — silent data loss, since every
    /// comma branch but the last lost its transformation (#462).
    ///
    /// In yq mode the two levels are **swapped**:
    ///
    /// ```text
    /// parse_expr        Exp   := parse_yq_comma_expr
    /// parse_yq_comma_expr     := parse_pipe_no_comma ( ',' parse_pipe_no_comma )*
    /// parse_pipe_no_comma     := parse_binding       ( '|' parse_binding       )*
    /// ```
    ///
    /// Real yq's parser is a shunting-yard operator-precedence parser whose own
    /// table (`pkg/yqlib/operation.go`, v4.53.3) gives `pipeOpType` precedence
    /// **30** and `unionOpType` (`,`) precedence **10** — pipe binds *tighter*
    /// than comma, so `A, B | C` is `A, (B | C)`, not jq's `(A, B) | C`. This is
    /// a fixed entry in that table, so it holds at every nesting depth: explicit
    /// parentheses restore jq's grouping (they are a boundary the shunting yard
    /// cannot see across), construction brackets do not — `[.a, .b | . + 10]` is
    /// `[1,12]` on real yq where jq gives `[11,12]` (#2420). Note that
    /// `parse_pipe_no_comma` is literally jq's own `ExpD` production, reused
    /// here: "a pipe chain that stops at a comma" is exactly what yq's higher
    /// pipe precedence makes each comma operand.
    fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        // #3397: a nested expression is its own scope, even inside an object
        // value.
        let expd = core::mem::replace(&mut self.expd_operand, false);
        let claimed = self.mode == ParserMode::Yq && self.claim_yq_semicolon_owner();
        let expr = match self.mode {
            ParserMode::Jq => self.parse_pipe_expr(),
            ParserMode::Yq => self.parse_yq_comma_expr(),
        };
        self.release_yq_minus_owner(claimed);
        self.expd_operand = expd;
        expr
    }

    /// Parse a yq-mode expression: `chain , chain , ...`, where each operand is
    /// a whole pipe chain rather than jq's single comma operand.
    ///
    /// The mirror image of [`Self::parse_pipe_expr`], and reached only from
    /// [`Self::parse_expr`] under [`ParserMode::Yq`]. See that method's doc for
    /// the precedence numbers this encodes.
    fn parse_yq_comma_expr(&mut self) -> Result<Expr, ParseError> {
        let first = self.parse_yq_boolean_expr()?;
        self.skip_ws();

        if self.peek() != Some(',') {
            return Ok(first);
        }

        let mut exprs = vec![first];
        let claimed = self.claim_yq_minus_owner(YqMinusOwner::Named(","));

        while self.peek() == Some(',') {
            self.next();
            self.skip_ws();
            let last = exprs.len() - 1;
            self.hoist_yq_traversal_onto(&mut exprs[last], true)?;
            exprs.push(self.parse_yq_boolean_expr()?);
            self.skip_ws();
        }

        self.release_yq_minus_owner(claimed);
        Ok(yq_union(exprs))
    }

    /// Parse a yq-mode `and`/`or` chain: `chain and chain or chain ...`, where
    /// each operand is a whole pipe chain.
    ///
    /// **yq mode only**, and the level [`Self::parse_and`]/[`Self::parse_or`]
    /// step aside for. Real yq's precedence table
    /// (`pkg/yqlib/operation.go`, v4.53.3) reads, loosest first,
    ///
    /// ```text
    /// ,(10)  <  and/or(20)  <  |(30)  <  = == < (40)  <  + * // (42)  <  select(52)
    /// ```
    ///
    /// where jq's `parser.y` reads `|  <  ,  <  //  <  =  <  or  <  and  <  ==`.
    /// Two consequences, and between them they are the whole of #2506:
    ///
    /// 1. `|` binds *tighter* than `and`/`or` here, so `A | B and C` is
    ///    `(A | B) and C`, not jq's `A | (B and C)`. `=` and `//` bind tighter
    ///    too, so `X = Y and Z` is `(X = Y) and Z` and `X // Y or Z` is
    ///    `(X // Y) or Z` -- both the opposite of jq. Captured live on
    ///    `a: {b: 1, c: false}` / `x: true`: `yq '.a | true and .b'` is `false`
    ///    (the right operand is `.b` *at the root*, absent) where jq's
    ///    `.a | (true and .b)` is `true`, and `yq '.a.b // .a.zz or false'` is
    ///    `true` where jq gives `1`.
    ///
    /// 2. `and` and `or` share one precedence, and yq's shunting yard
    ///    (`expression_postfix.go`) pops only on *strictly* greater precedence,
    ///    so an equal-precedence chain stays on the stack and nests to the
    ///    **right**: `A and B or C` is `A and (B or C)`, where jq ranks `and`
    ///    above `or` and gives `(A and B) or C`. Captured live:
    ///    `yq 'false and true or true'` is `false`, jq's is `true`.
    ///
    /// The operands themselves are evaluated exactly as before -- this is a
    /// grouping change only. Writing yq's grouping out with parentheses already
    /// reproduced its answers here before this level existed (`(.a | true) and
    /// .b` was `false` in both tools), which is what identified the divergence
    /// as precedence rather than an operand-context rule (#2506; #2460's
    /// empty-operand rule and #2470's read-only scope are unchanged).
    ///
    /// The fold is built iteratively rather than by recursing on the right, so
    /// a long `a and b and c ...` chain costs stack depth only through
    /// [`Self::check_expr_nesting`]'s own accounting, as
    /// [`Self::parse_and`]'s loop already did (#1156).
    fn parse_yq_boolean_expr(&mut self) -> Result<Expr, ParseError> {
        let mut operands = vec![self.parse_pipe_no_comma()?];
        let mut ops: Vec<bool> = Vec::new();
        let mut claimed = false;

        loop {
            self.skip_ws();
            let is_and = if self.matches_keyword("and") {
                true
            } else if self.matches_keyword("or") {
                false
            } else {
                break;
            };
            self.consume_keyword(if is_and { "and" } else { "or" });
            self.skip_ws();
            if ops.is_empty() {
                claimed = self.claim_yq_minus_owner(YqMinusOwner::Named(if is_and {
                    "and"
                } else {
                    "or"
                }));
            }
            ops.push(is_and);
            self.check_expr_nesting(ops.len())?;
            let last = operands.len() - 1;
            self.hoist_yq_traversal_onto(&mut operands[last], true)?;
            operands.push(self.parse_pipe_no_comma()?);
        }
        self.release_yq_minus_owner(claimed);

        // Right-associative fold: the last operand is the innermost right-hand
        // side, and each operator wraps the operand to its left around it.
        let mut expr = operands
            .pop()
            .expect("parse_yq_boolean_expr always pushes a first operand");
        while let Some(is_and) = ops.pop() {
            let left = operands
                .pop()
                .expect("one operand more than operators by construction");
            expr = if is_and {
                Expr::And(Box::new(left), Box::new(expr))
            } else {
                Expr::Or(Box::new(left), Box::new(expr))
            };
        }
        Ok(expr)
    }

    /// jq's `ExpD` production -- a pipe chain that stops at a comma -- plus
    /// yq's own `and`/`or` level on top of it in `Yq` mode.
    ///
    /// The operand positions that parse at "pipe but not comma" precedence
    /// (an object value) sit *below* a comma and so, in yq, below `and`/`or`
    /// as well: yq's `createMapOpType`
    /// is precedence 15 and `,` is 10, both under `and`/`or`'s 20. Captured
    /// live: `yq '{"k": .a | .b and .c}'` is `{"k":false}`, i.e.
    /// `k: ((.a | .b) and .c)` (#2506). In jq mode this is exactly
    /// [`Self::parse_pipe_no_comma`], unchanged.
    fn parse_pipe_no_comma_with_booleans(&mut self) -> Result<Expr, ParseError> {
        match self.mode {
            ParserMode::Jq => self.parse_pipe_no_comma(),
            ParserMode::Yq => self.parse_yq_boolean_expr(),
        }
    }

    /// Parse a pipe expression: `stage | stage | ...`, where each stage is a
    /// comma list.
    ///
    /// jq mode only — yq ranks the two operators the other way round and goes
    /// through [`Self::parse_yq_comma_expr`] instead (#2420).
    fn parse_pipe_expr(&mut self) -> Result<Expr, ParseError> {
        let first = self.parse_comma_expr()?;
        self.skip_ws();

        if self.peek() != Some('|') {
            return Ok(first);
        }

        let mut exprs = vec![first];

        while self.peek() == Some('|') {
            self.next();
            self.skip_ws();
            exprs.push(self.parse_comma_expr()?);
            self.skip_ws();
        }

        Ok(Expr::pipe(exprs))
    }

    /// #6081/#8585: yq's `is_key`, whether the node is a mapping key node. Out of line so the
    /// recursive primary parser's frame stays small (a deeper frame overflowed a 40-deep `def`
    /// chain on ARM64 Linux).
    #[inline(never)]
    fn parse_yq_is_key(&mut self, keyword_start: usize) -> Result<Expr, ParseError> {
        self.consume_keyword("is_key");
        self.zero_arity_or_wrong_arity_call(
            keyword_start,
            Some("is_key"),
            Expr::Builtin(Builtin::IsKey),
        )
    }

    /// Parse one pipe stage: `expr, expr, ...`.
    ///
    /// jq mode only, as the sole caller [`Self::parse_pipe_expr`] is.
    fn parse_comma_expr(&mut self) -> Result<Expr, ParseError> {
        let first = self.parse_binding()?;
        self.skip_ws();

        if self.peek() != Some(',') {
            return Ok(first);
        }

        let mut exprs = vec![first];

        while self.peek() == Some(',') {
            self.next();
            self.skip_ws();
            exprs.push(self.parse_binding()?);
            self.skip_ws();
        }

        Ok(Expr::comma(exprs))
    }

    /// #3038: jq's grammar only allows a `Term` immediately before `as` -- a
    /// bare `if`/`reduce`/`foreach` is not one (only `(if ... end)` etc.
    /// are), so jq rejects this at compile time even though every other
    /// operand shape (including one ending in a binary operator whose
    /// *last* operand is a plain Term, like `1 + 2 as $z`) is fine.
    /// Confirmed live against `/usr/bin/jq` 1.7.1: exit 3, `syntax error,
    /// unexpected as, expecting end of file` for every row this rejects.
    ///
    /// Shared by [`Self::parse_binding`] (the general `EXPR as PATTERN |
    /// BODY` construct) and `reduce`/`foreach`'s own dedicated internal `as`
    /// clause (`parse_reduce_expr`/`parse_foreach_expr`) -- both positions
    /// carry the identical restriction, confirmed live (`reduce if true
    /// then (1,2) else (3,4) end as $i (0;.+$i)` is rejected the same way).
    /// Call right after parsing whatever comes before `as`, before
    /// consuming the keyword itself.
    fn require_term_before_as(&self) -> Result<(), ParseError> {
        if self.last_primary_is_term {
            Ok(())
        } else {
            // #3038 review: this also fires for a trailing `?` suppression
            // and for unary-minus/`try` propagating a non-Term operand --
            // "wrap a bare if/reduce/foreach" would be wrong advice there
            // (there may be no if/reduce/foreach at all, e.g. `1? as $z`),
            // so the message stays generic about *what* rather than
            // guessing *why*, matching real jq's own equally generic
            // wording here ("unexpected as, expecting end of file").
            Err(ParseError::new(
                "unexpected 'as': the value before 'as' must be a term",
                self.pos,
            ))
        }
    }

    /// Parse one comma operand: an expression, optionally followed by an `as`
    /// binding (`expr as $var | body`, `expr as {pattern} | body`).
    ///
    /// `as` belongs *below* the comma, not beside the pipe, because its body
    /// swallows everything to its right: jq reads `1,2 as $x | $x | .+10` as
    /// `1, (2 as $x | $x | .+10)`, printing `1` then `12` — not
    /// `(1,2) as $x | ...`. Binding it above the comma would capture the whole
    /// comma list as the bound expression.
    fn parse_binding(&mut self) -> Result<Expr, ParseError> {
        let expr = self.parse_assignment()?;
        self.skip_ws();

        // Phase 8: simple var; Phase 9: patterns.
        if self.matches_keyword("as") {
            self.require_term_before_as()?;
            self.consume_keyword("as");
            self.skip_ws();
            return self.parse_as_pattern(expr);
        }

        if self.mode == ParserMode::Yq && self.matches_keyword("ireduce") {
            if let Some(op) = self.yq_forty_op.take() {
                return self.finish_ireduce_non_var_lhs(expr, op);
            }
        }

        if self.mode == ParserMode::Yq && self.matches_keyword("ref") {
            return self.parse_ref_binding(&expr);
        }

        Ok(expr)
    }

    /// Parse a single pattern, plus any `?//`-separated alternatives (jq
    /// mode only). Always returns at least one pattern -- the caller
    /// decides what a single-element result means: `parse_as_pattern`
    /// below still special-cases a bare `$var` into the simpler
    /// `Expr::As` node; `reduce`/`foreach` (#1365) have no such fast path
    /// and always keep the `Vec<Pattern>` shape.
    ///
    /// `?//` is real jq syntax (since jq 1.6) but real yq's own parser
    /// rejects it outright ("lexer: invalid input text", confirmed live
    /// against yq v4.53.3) -- gated to jq mode only so yq mode keeps
    /// erroring on it the same way, rather than silently accepting
    /// broader syntax than the oracle it's meant to match.
    fn parse_pattern_alternatives(&mut self) -> Result<Vec<Pattern>, ParseError> {
        let first_pattern = self.parse_pattern()?;
        self.skip_ws();
        let mut patterns = vec![first_pattern];
        if self.mode == ParserMode::Jq {
            while self.peek_str(3) == "?//" {
                self.next();
                self.next();
                self.next();
                self.skip_ws();
                patterns.push(self.parse_pattern()?);
                self.skip_ws();
            }
        }
        Ok(patterns)
    }

    /// The `ireduce (INIT; UPDATE)` after yq's `SRC as $v` (#5456): `reduce SRC as $v (INIT; UPDATE)`.
    ///
    /// Out of line, so its locals stay off the frame of [`Self::parse_as_pattern`], which every `as`
    /// binding pays for (#7617).
    #[inline(never)]
    fn parse_ireduce(&mut self, expr: Expr, patterns: Vec<Pattern>) -> Result<Expr, ParseError> {
        self.consume_keyword("ireduce");
        self.skip_ws();
        self.expect('(')?;
        self.skip_ws();
        // yq's `ireduce` is a two-argument operator whose right side is the `(INIT; UPDATE)` block,
        // so it is the operator left short when a `-` with no left operand or a bare `first` turns
        // up anywhere in its arguments (`'ireduce' expects 2 args but there is 1`, v4.53.3; #8444).
        let claimed = self.claim_yq_minus_owner(YqMinusOwner::Named("ireduce"));
        let init = self.parse_expr()?;
        self.skip_ws();
        if matches!(init, Expr::Comma(_)) {
            let union = self.finish_ireduce_union_init();
            self.release_yq_minus_owner(claimed);
            return union;
        }
        self.expect(';')?;
        self.skip_ws();
        let update = self.parse_ireduce_update()?;
        self.release_yq_minus_owner(claimed);
        self.expect(')')?;
        let (expr, patterns, update) = bind_ireduce_node_reads(expr, patterns, &init, update);
        Ok(Expr::Reduce {
            input: Box::new(expr),
            patterns,
            init: Box::new(init),
            update: Box::new(update),
        })
    }

    /// A yq `ireduce`'s UPDATE, from just after INIT's `;` to the closing `)`, which it leaves
    /// unread.
    ///
    /// yq's `;` is a BLOCK, of `,`'s precedence and associating to the right as `,` does (#7617), so
    /// a second `;` makes the block's right side a block too: `(0; U; V)` is `0; (U; V)`, with
    /// `U; V` as UPDATE (#8001). A BLOCK evaluated as a value is yq's `emptyOperator`, which
    /// yields nothing and evaluates neither side, so UPDATE is its unions up to the operand before
    /// the first `;`: `(0; A, B; V)` is `0; (A, (B; V))`, whose UPDATE is `A` alone, and
    /// `(0; U; V)` drops every accumulator at the first source node (the fold then prints nothing,
    /// and prints INIT over an empty source). The block's sides stay in the tree as the untaken
    /// branch of `if false then (B, V) else empty end`, which never runs them, so an `error` or a
    /// `$name` there never fires, while the resolver still rejects an undefined function in them,
    /// as yq's lexer rejects one. (`empty | (B, V)` would not do: a yq literal after a stage that
    /// yields nothing still answers.) That
    /// union is a fresh list next to the block, so identity operands do not collapse
    /// (`(0; ., .; 9)` keeps both, [`yq_union`]).
    #[inline(never)] // out of line, so its operand list stays off `parse_ireduce`'s frame
    fn parse_ireduce_update(&mut self) -> Result<Expr, ParseError> {
        let expd = core::mem::replace(&mut self.expd_operand, false);
        let operands = self.parse_yq_union_operands();
        self.expd_operand = expd;
        let mut operands = operands?;
        if self.peek() != Some(';') {
            return Ok(yq_union(operands));
        }
        let mut block = vec![operands.pop().expect("at least one operand")];
        while self.peek() == Some(';') {
            self.next();
            self.skip_ws();
            block.push(self.parse_expr()?);
            self.skip_ws();
        }
        operands.push(Expr::If {
            cond: Box::new(Expr::Literal(Literal::Bool(false))),
            then_branch: Box::new(Expr::comma(block)),
            else_branch: Box::new(Expr::Builtin(Builtin::Empty)),
        });
        Ok(Expr::comma(operands))
    }

    /// The operands of a yq-mode `,` list, each a whole pipe chain (see
    /// [`Self::parse_yq_comma_expr`]), up to the first character that is not a `,`.
    fn parse_yq_union_operands(&mut self) -> Result<Vec<Expr>, ParseError> {
        let mut operands = vec![self.parse_yq_boolean_expr()?];
        self.skip_ws();
        while self.peek() == Some(',') {
            self.next();
            self.skip_ws();
            operands.push(self.parse_yq_boolean_expr()?);
            self.skip_ws();
        }
        Ok(operands)
    }

    /// The rest of a yq `ireduce (INIT, ...` whose INIT is an unparenthesised union (#7617), from
    /// just after that union to the closing `)`, and the error yq raises for it.
    ///
    /// yq's `,` and `;` share one precedence and associate to the right (`expression_postfix.go`
    /// pops an operator only on a strictly greater precedence), so `(0, 1; U)` is `0, (1; U)`: the
    /// block `reduceOperator` requires is not the argument's top, and it fails with `reduce must be
    /// given a block, got UNION instead` before it evaluates SRC, INIT or UPDATE. The check is at
    /// evaluation, so the expression is yq's `error` with that message, which fires where yq's fold
    /// runs in a pipe: over an empty source or a `select(false)` context too, and not behind a
    /// short-circuited `false and`. Under `|=` or `with_entries`, a right side whose context empties
    /// before the fold does not run it, where yq still raises (#8002). Whatever follows the union
    /// parses as an expression list, as yq's would (`(0, 1)`, `(0, 1; .; .)`).
    #[cold]
    #[inline(never)] // one rare call site: out of line, so it does not grow the parser's frame
    fn finish_ireduce_union_init(&mut self) -> Result<Expr, ParseError> {
        while self.peek() == Some(';') {
            self.next();
            self.skip_ws();
            self.parse_expr()?;
            self.skip_ws();
        }
        self.expect(')')?;
        Ok(Expr::Error(Some(Box::new(Expr::Literal(Literal::String(
            "reduce must be given a block, got UNION instead".into(),
        ))))))
    }

    /// A yq `ireduce (...)` whose left operand is a precedence-40 operator rather than `as`
    /// (#8003), e.g. `.[0] = .[] as $x ireduce (0; .)`.
    ///
    /// In yq, `=`, `|=`, `+=`, `-=`, comparisons and metadata assignments share precedence 40 with
    /// `as` and associate to the right, while `ireduce` sits at precedence 35. So the outermost
    /// precedence-40 operator `op` becomes `ireduce`'s left operand, and `reduceOperator` rejects
    /// it before evaluating LHS or the `(INIT; UPDATE)` block (even if INIT is a union or has no
    /// `;`). The check runs at evaluation time, so the expression is yq's `error` with that
    /// message, firing on empty inputs and behind `select(false)` and skipped behind `false and`.
    #[cold]
    #[inline(never)]
    fn finish_ireduce_non_var_lhs(&mut self, lhs: Expr, op: YqFortyOp) -> Result<Expr, ParseError> {
        self.consume_keyword("ireduce");
        self.skip_ws();
        self.expect('(')?;
        self.skip_ws();
        let claimed = self.claim_yq_minus_owner(YqMinusOwner::Named("ireduce"));
        let mut discarded = vec![lhs];
        let parsed = (|| {
            discarded.push(self.parse_expr()?);
            self.skip_ws();
            while self.peek() == Some(';') {
                self.next();
                self.skip_ws();
                discarded.push(self.parse_expr()?);
                self.skip_ws();
            }
            self.expect(')')
        })();
        self.release_yq_minus_owner(claimed);
        parsed?;
        let msg = alloc::format!(
            "reduce must be given a variables assignment, got {} instead",
            op.yq_name()
        );
        Ok(yq_error_with_discarded(&msg, Expr::comma(discarded)))
    }

    /// Parse the pattern part of an `as` binding, including any
    /// `?//`-separated alternatives (`. as [$a] ?// {$a} | ...`).
    /// Called after "as" has been consumed.
    fn parse_as_pattern(&mut self, expr: Expr) -> Result<Expr, ParseError> {
        let mut patterns = self.parse_pattern_alternatives()?;
        if self.mode == ParserMode::Yq && self.matches_keyword("ireduce") {
            return self.parse_ireduce(expr, patterns);
        }
        self.expect('|')?;
        self.skip_ws();
        // #7475: a binding's body re-enters the whole operator ladder, which the expression depth
        // limit does not count, so a long chain of bindings is held to the native-stack floor.
        if super::eval::native_stack_exhausted() {
            return Err(stack_exhausted_error(self.pos));
        }
        let body = match self.mode {
            ParserMode::Jq => self.parse_expr()?,
            // The body is a pipe chain, and a pipe binds tighter than `,` and `and`/`or` in yq:
            // `1 as $z | $z, $y` is `(1 as $z | $z), $y`, so `$y` is not in the binding's scope
            // (#4183). Still a scope of its own, as `parse_expr` makes it.
            ParserMode::Yq => {
                let expd = core::mem::replace(&mut self.expd_operand, false);
                // #8048: yq's `as` is an operator of its own, and the `|` after the pattern
                // takes the binding as its left side.
                let claimed = self.claim_yq_minus_owner(YqMinusOwner::Named("|"));
                let body = self.parse_pipe_no_comma();
                self.release_yq_minus_owner(claimed);
                self.expd_operand = expd;
                body?
            }
        };

        // No `?//` alternatives: keep the simpler, pre-existing `Expr::As`
        // shape for a bare `$var` pattern (every other `Expr::As` call site
        // in this file is unaffected by `?//`'s addition), and
        // `Expr::AsPattern` with a single-element `patterns` for `{...}`/
        // `[...]`, exactly as before this feature existed.
        match patterns.as_slice() {
            [Pattern::Var(_)] => {
                let Pattern::Var(var) = patterns.pop().expect("checked len == 1 above") else {
                    unreachable!("matched Pattern::Var above")
                };
                let body = if self.mode == ParserMode::Yq {
                    yq_var_write_rebind(&var, body)
                } else {
                    body
                };
                Ok(Expr::As {
                    expr: Box::new(expr),
                    var,
                    body: Box::new(body),
                })
            }
            _ => {
                if patterns.len() > 1 {
                    crate::jq::eval::note_alternative_bind_parsed();
                }
                Ok(Expr::AsPattern {
                    expr: Box::new(expr),
                    patterns,
                    body: Box::new(body),
                })
            }
        }
    }

    /// Parse a pipe expression that stops at a `,` — deliberately *not* a full
    /// [`Self::parse_expr`].
    ///
    /// Two kinds of position want this:
    ///
    /// 1. **Object-construction values**, jq's `ExpD` production. Inside
    ///    `{...}` a `,` separates entries, so `{a: 1, b: 2}` must not read
    ///    `1, b` as one value.
    /// 2. **Every comma operand in yq mode** ([`Self::parse_yq_comma_expr`]),
    ///    where real yq's own precedence table ranks `|` (30) above `,` (10),
    ///    making "a pipe chain that stops at a comma" the whole of one comma
    ///    operand rather than a restricted sub-position (#2420).
    ///
    /// Every *other* body that once called this — `if` branches, `def` bodies,
    /// `reduce`/`foreach` slots, `label` bodies, string interpolation — is a
    /// full `Exp` in jq and now says so (#462).
    fn parse_pipe_no_comma(&mut self) -> Result<Expr, ParseError> {
        let first = self.parse_binding()?;
        self.skip_ws();

        if self.peek() != Some('|') {
            return Ok(first);
        }

        let yq = self.mode == ParserMode::Yq;
        let mut exprs = Vec::new();
        let mut last_stage_start = 0;
        let mut pending_as: Vec<(usize, String, Expr)> = Vec::new();
        push_pipe_stage(&mut exprs, first, yq);
        let claimed = self.claim_yq_minus_owner(YqMinusOwner::Named("|"));

        while self.peek() == Some('|') {
            self.next();
            self.skip_ws();
            let mut hoisted_as = None;
            if self.yq_min_max_hoists.is_some()
                && self
                    .peek()
                    .is_some_and(|c| matches!(c, '(' | '[' | '@') || is_ident_start_char(c))
            {
                hoisted_as =
                    self.hoist_yq_min_max_traversal(&mut exprs, last_stage_start, true, true)?;
            }
            let stage = self.parse_binding()?;
            // A traversal pushed as a stage that the operator's reading did not skip.
            if self.yq_min_max_traversal.0 != 0 {
                return Err(ParseError::new(
                    "bad expression, please check expression syntax",
                    self.yq_min_max_traversal.0,
                ));
            }
            if let Some((var, bound)) = hoisted_as {
                pending_as.push((exprs.len(), var, bound));
            }
            last_stage_start = exprs.len();
            push_pipe_stage(&mut exprs, stage, yq);
            self.skip_ws();
        }
        self.release_yq_minus_owner(claimed);

        if self.mode == ParserMode::Yq {
            while let Some((at, var, bound)) = pending_as.pop() {
                let body = self.finish_yq_pipe(exprs.split_off(at));
                exprs.push(Expr::As {
                    expr: Box::new(bound),
                    var,
                    body: Box::new(body),
                });
            }
            let mut contexts = Vec::new();
            yq_first_node_pipe(
                &mut exprs,
                &mut contexts,
                &mut self.yq_key_context_seq,
                self.jq_extensions,
                self.in_path_arg == 0,
            );
            let mut expr = self.finish_yq_pipe(exprs);
            for (var, first) in contexts.into_iter().rev() {
                expr = Expr::As {
                    expr: Box::new(first),
                    var,
                    body: Box::new(expr),
                };
            }
            return Ok(expr);
        }
        Ok(Expr::pipe(exprs))
    }

    /// Finalise a yq pipe stage list outside path-argument positions.
    fn finish_yq_pipe(&self, exprs: Vec<Expr>) -> Expr {
        if self.in_path_arg == 0 {
            yq_var_stage_once(yq_assign_after_descent(exprs), self.jq_extensions)
        } else {
            Expr::pipe(exprs)
        }
    }

    // =========================================================================
    // Module System Parsing
    // =========================================================================

    /// Parse a complete program including module directives.
    fn parse_program(&mut self) -> Result<Program, ParseError> {
        let mut program = Program::default();
        if self.mode == ParserMode::Yq && !self.jq_extensions {
            self.yq_min_max_hoists = Some(Vec::new());
        }

        self.skip_ws();

        // Real yq has no module system: its lexer rejects `module`, `import`
        // and `include` outright (`invalid input text`, yq v4.53.3). Parsing
        // them and then dropping them, as `run_yq` does for lack of a
        // `ModuleLoader`, answers a filter yq refuses (#2683). Unconditional,
        // not behind `--jq-extensions`: the flag has no loader to back it.
        if self.mode == ParserMode::Yq {
            for directive in ["module", "import", "include"] {
                if self.matches_keyword(directive) {
                    return Err(ParseError::new(
                        format!(
                            "\"{directive}\" is not part of yq's syntax (yq has no module system)"
                        ),
                        self.pos,
                    ));
                }
            }
        }

        // Parse optional module declaration
        if self.matches_keyword("module") {
            program.module = Some(self.parse_module_declaration()?);
        }

        // Parse import and include directives. The two kinds live in separate
        // `Program` lists, but `decl_index` assigns every directive one slot
        // in the combined source order so a consumer can tell which of an
        // `import` and an `include` came last (#2857).
        let mut decl_index = 0usize;
        loop {
            self.skip_ws();
            if self.matches_keyword("import") {
                program.imports.push(self.parse_import(decl_index)?);
                decl_index += 1;
            } else if self.matches_keyword("include") {
                program.includes.push(self.parse_include(decl_index)?);
                decl_index += 1;
            } else {
                break;
            }
        }

        // Parse the main expression (which may include function definitions at module level)
        self.skip_ws();
        if !self.is_eof() {
            let (expr, has_main_expr) = self.parse_module_body()?;
            program.expr = expr;
            program.has_main_expr = has_main_expr;
        }

        Ok(program)
    }

    /// Parse module body - handles standalone function definitions
    /// In module files, `def foo: ...; def bar: ...;` doesn't need a trailing expression.
    /// The flag says whether there was one (#5351): the tree is the same either way.
    fn parse_module_body(&mut self) -> Result<(Expr, bool), ParseError> {
        self.skip_ws();

        // Collect function definitions at module level
        let mut defs: Vec<(String, Vec<Param>, Expr)> = Vec::new();
        // #7475: how many this thread's native stack has room for.
        let room_for = super::eval::native_stack_room().map(|room| room / DEF_CHAIN_LINK_STACK);

        // Parse function definitions until we hit something that isn't one
        while self.matches_keyword("def") {
            self.reject_unless_jq_extensions("def")?;
            let offset = self.pos;
            if room_for.is_some_and(|room_for| defs.len() >= room_for) {
                return Err(stack_exhausted_error(offset));
            }
            let (name, params, body) = self.parse_func_def_parts()?;
            self.def_sites.push(DefSite {
                name: name.clone(),
                arity: params.len(),
                offset,
                end: self.pos,
            });
            defs.push((name, params, body));
            self.skip_ws();
        }

        // Parse the remaining expression (or use Identity if nothing left)
        let has_main_expr = !self.is_eof();
        let tail_expr = if has_main_expr {
            self.parse_expr()?
        } else {
            Expr::Identity
        };

        // Wrap the tail expression with the function definitions in reverse order
        let mut result = tail_expr;
        for (name, params, body) in defs.into_iter().rev() {
            result = Expr::FuncDef {
                name,
                params,
                body: Box::new(body),
                then: Box::new(result),
                bound: FuncDefBound::default(),
            };
        }

        Ok((result, has_main_expr))
    }

    /// Parse just the function definition parts (name, params, body) without the "then" clause
    fn parse_func_def_parts(&mut self) -> Result<(String, Vec<Param>, Expr), ParseError> {
        self.consume_keyword("def");
        self.skip_ws();

        let name = self.parse_def_name()?;
        self.skip_ws();

        // Parse optional parameters
        let params = self.parse_func_params()?;

        self.skip_ws();
        self.expect(':')?;
        self.skip_ws();

        // Parse function body
        let body = self.parse_expr()?;
        self.skip_ws();

        // Expect semicolon
        self.expect(';')?;
        self.forget_yq_semicolon();

        Ok((name, params, body))
    }

    /// Parse module declaration: `module { ... };`
    fn parse_module_declaration(&mut self) -> Result<ModuleMeta, ParseError> {
        self.consume_keyword("module");
        self.skip_ws();

        let metadata = self.parse_metadata_object()?;

        self.skip_ws();
        if self.peek() != Some(';') {
            return Err(ParseError::new(
                "expected ';' after module declaration",
                self.pos,
            ));
        }
        self.next();

        Ok(ModuleMeta { metadata })
    }

    /// Parse import directive: `import "path" as name;` or `import "path" as $name;`
    fn parse_import(&mut self, decl_index: usize) -> Result<Import, ParseError> {
        self.consume_keyword("import");
        self.skip_ws();

        // Parse the path string
        let path = self.parse_import_path()?;

        self.skip_ws();

        // Expect 'as'
        if !self.matches_keyword("as") {
            return Err(ParseError::new(
                "expected 'as' in import directive",
                self.pos,
            ));
        }
        self.consume_keyword("as");
        self.skip_ws();

        // Parse the alias (optionally prefixed with $). The `$` is what
        // distinguishes a *data* import from a module import, so record it
        // rather than just consuming it (#2865) -- `Import::data`.
        let data = self.peek() == Some('$');
        let alias_offset = self.pos;
        if data {
            self.next();
        }
        let alias = self.parse_ident()?;
        if data {
            // #7458: `$__loc__` is its own token, not a `BINDING`, so it names no data import.
            self.reject_loc_as_binding_name(&alias, Some("IDENT or BINDING"), alias_offset)?;
        } else {
            self.reject_reserved_word_as_name(&alias, "IDENT or BINDING", alias_offset)?;
        }

        self.skip_ws();

        // Parse optional metadata: any constant expression, not only an object literal (#5344)
        let metadata = if self.peek() == Some(';') {
            None
        } else {
            Some(self.parse_metadata_object()?)
        };

        self.skip_ws();
        if self.peek() != Some(';') {
            return Err(ParseError::new(
                "expected ';' after import directive",
                self.pos,
            ));
        }
        self.next();

        Ok(Import {
            path,
            alias,
            data,
            metadata,
            decl_index,
        })
    }

    /// The path of an `import` or `include`: jq's `ImportFrom`, a constant `String`, which may carry
    /// a format prefix (`import @text "m" as m;`, #7456). The format never runs on a string with
    /// no interpolation, so the path is the literal.
    ///
    /// An interpolated one (`include "\(1)";`) is read as the `String` it is and then refused as
    /// jq's `ImportFrom` action refuses it (#7710): `Import path must be constant`, at the start of
    /// the `String` (its format prefix, when there is one), recorded among the errors the parse
    /// goes on past, with an empty path in its place. jq reports it when the `String` is reduced,
    /// so after any error inside the string (`"\q\(1)"` is the bad escape, then this) and before
    /// any after it: the record is keyed by the closing quote, which no other record can share.
    fn parse_import_path(&mut self) -> Result<String, ParseError> {
        if self.mode != ParserMode::Jq {
            return self.parse_string_literal();
        }
        let start = self.pos;
        if self.peek() == Some('@') {
            self.parse_format_string()?;
            self.skip_ws();
        }
        match self.parse_string_or_interpolation()? {
            Expr::Literal(Literal::String(path)) => Ok(path.to_string()),
            _ => {
                self.deferred_key_errors
                    .entry(self.pos - 1)
                    .or_insert_with(|| ParseError::new("Import path must be constant", start));
                Ok(String::new())
            }
        }
    }

    /// Parse include directive: `include "path";`
    fn parse_include(&mut self, decl_index: usize) -> Result<Include, ParseError> {
        self.consume_keyword("include");
        self.skip_ws();

        // Parse the path string
        let path = self.parse_import_path()?;

        self.skip_ws();

        // Parse optional metadata: any constant expression, not only an object literal (#5344)
        let metadata = if self.peek() == Some(';') {
            None
        } else {
            Some(self.parse_metadata_object()?)
        };

        self.skip_ws();
        if self.peek() != Some(';') {
            return Err(ParseError::new(
                "expected ';' after include directive",
                self.pos,
            ));
        }
        self.next();

        Ok(Include {
            path,
            metadata,
            decl_index,
        })
    }

    /// Parse the metadata of a `module` header or an `import`/`include` directive: any
    /// expression, folded to an object the way jq folds it (#5344).
    ///
    /// jq reads an ordinary expression here, not an object literal, and requires it to be
    /// constant (see [`fold_constant`]): `{search:(1+2)}`, `({a:1}+{b:2})`, `{a:[1,(2+3)]}` are
    /// accepted, `{a:.}` is `Module metadata must be constant`, and an expression that
    /// folds to anything but an object is `Module metadata must be an object`. Both errors
    /// are reported at the start of the expression.
    fn parse_metadata_object(&mut self) -> Result<MetaObject, ParseError> {
        let start = self.pos;
        let expr = self.parse_expr()?;
        // The lexer reads `-1` as one negative literal, so the tree cannot tell it from a
        // literal; jq's unary minus is a call, which is not constant.
        let folded = if has_unary_minus(&self.input[start..self.pos]) {
            None
        } else {
            fold_constant(&expr)
        };
        let Some(folded) = folded else {
            return Err(ParseError::new("Module metadata must be constant", start));
        };
        match folded.as_object() {
            Some(fields) => Ok(fields
                .iter()
                .map(|(key, value)| (key.to_owned(), meta_from_owned(value)))
                .collect()),
            None => Err(ParseError::new("Module metadata must be an object", start)),
        }
    }

    /// Parse a namespaced call: `namespace::func` or `namespace::func(args)`.
    /// Called when we've seen an identifier followed by `::`. `start_pos` is
    /// the byte offset of the namespace identifier's first byte -- the
    /// call's own start, before `::` was consumed.
    fn parse_namespaced_call(
        &mut self,
        start_pos: usize,
        namespace: String,
    ) -> Result<Expr, ParseError> {
        // Consume '::'
        self.next();
        self.next();

        // Parse function name. Both oracles require it to immediately follow
        // the `::` (`mymod::func`); `mymod:: func` is a syntax error, hence no
        // `skip_ws()` between the token and the identifier here (#3116).
        // jq's lexer reads `a::b::c` as one `IDENT` (#5590): the namespace is everything
        // before the last `::`, as for a `def a::b::c: ...` it names.
        let qualified = self.parse_qualified_ident()?;
        let (namespace, name) = match qualified.rsplit_once("::") {
            Some((rest, last)) => (format!("{namespace}::{rest}"), last.to_string()),
            None => (namespace, qualified),
        };
        self.skip_ws();

        // Parse optional arguments
        let args = if self.peek() == Some('(') {
            self.next();
            self.skip_ws();
            let mut args = Vec::new();
            while self.peek() != Some(')') {
                // Full expression per `;`-separated slot (#155).
                args.push(self.parse_expr()?);
                self.skip_ws();
                if self.peek() == Some(';') {
                    self.next();
                    self.skip_ws();
                }
            }
            self.next(); // consume ')'
            args
        } else {
            Vec::new()
        };

        // #3010: record this call site under its `namespace::name` spelling
        // -- the same form `rewrite_namespaced_calls` (jq_runner/module_loader.rs) joins an
        // unresolved namespaced call's diagnostic name into -- so
        // `report_unresolved_call` can find its real position via this table
        // instead of falling back to `locate_identifier_from`'s comment/
        // string-unaware text search, which could cite an unrelated earlier
        // occurrence of the same spelling.
        self.record_call_site(format!("{namespace}::{name}"), args.len(), start_pos);

        Ok(Expr::NamespacedCall {
            namespace,
            name,
            args,
        })
    }
}

/// The yq-mode union of the operands `exprs` of one unparenthesised `,` list, at least one.
///
/// #2451 rule 2: a union of two identities yields the list *once*.
///
/// Real yq's `,` (`pkg/yqlib/operator_union.go:32`, v4.53.3) appends
/// its right operand's nodes only `if rhs.MatchingNodes !=
/// lhs.MatchingNodes` -- a Go pointer comparison on the backing
/// `*list.List`, there so that two self-modifying operands don't get
/// double-counted. `.` (`operator_self.go`, `return context, nil`)
/// hands back its input context object untouched, and so does a pipe
/// of `.`s (`operator_pipe.go` builds its RHS context with
/// `ChildContext(lhs.MatchingNodes)`, reusing the same list), so the
/// guard fires for them too. Every other operator builds a fresh list
/// via `ChildContext(list.New())` and is always appended.
///
/// Chained `,` is right-associative in yq (`expression_postfix.go`
/// pops only on *strictly* greater precedence, and `,`'s is equal to
/// its own), so only the innermost pair can ever collapse -- which,
/// for the flat operand list this parser builds, is exactly "drop the
/// last operand when the last two are both identity-transparent",
/// applied once. Live-captured on `a: {c: 3, d: 4}\nb: {c: 5, d: 6}`,
/// where `(.a, .b) | (., ., ...)` with 1..7 dots prints
/// `2, 2, 4, 6, 8, 10, 12` lines -- `2 * max(1, n - 1)`, which is what
/// one dropped operand and no other change produces.
///
/// The survivor is kept as a **one-branch `Expr::Comma`**, not
/// unwrapped to the bare operand: a union always builds itself a
/// *fresh* list, so an enclosing `,` must still append it. Real yq
/// agrees -- `(.a, .b) | ((., .), .)` and `(.a, .b) | (., (., .))`
/// both print 4 lines, where unwrapping the inner pair back to `.`
/// would collapse the outer pair too and print 2. A one-branch union
/// evaluates to exactly its branch, so nothing else changes.
/// #4184: yq's `{...}` is `COLLECT_OBJECT` over a `UNION` of entries, so the same
/// pointer-compare tail collapse as [`yq_union`] applies to two trailing bare entries.
#[cold]
#[inline(never)]
fn collapse_yq_bare_object_tail(entries: &mut Vec<ObjectEntry>) {
    let tail = &entries[entries.len() - 2..];
    if matches!(tail[0].key, ObjectKey::Bare) && matches!(tail[1].key, ObjectKey::Bare) {
        let key = |e: &Expr| yq_union_list_identity(e, Some(YqUnionList::Input), true);
        let (left, right) = (key(&tail[0].value), key(&tail[1].value));
        if left.is_some() && left == right {
            entries.pop();
        }
    }
}

fn yq_union(mut exprs: Vec<Expr>) -> Expr {
    if exprs.len() >= 2 {
        let tail = &exprs[exprs.len() - 2..];
        let key = |e: &Expr| yq_union_list_identity(e, Some(YqUnionList::Input), true);
        let (left, right) = (key(&tail[0]), key(&tail[1]));
        if left.is_some() && left == right {
            exprs.pop();
            return Expr::Comma(exprs);
        }
    }
    Expr::comma(exprs)
}

/// The list a yq-mode `,` operand evaluates to when the operand does not build one, `None` when
/// it does.
///
/// That is the property real yq's `,` pointer-compares on -- see
/// [`yq_union`] for the mechanism and the captured sequence. In the surface
/// language `.` hands back the list it was given, and so do the two shapes that are transparently
/// `.`: parentheses, and a pipe whose every stage is itself transparent (`. | .`, live-verified to
/// collapse: `(.a, .b) | ((. | .), .)` prints 2 lines, not 4). A `$name` hands back the list the
/// variable is stored in (#4183). A pipe passes the list on to its next stage, so `. | $a` is the
/// variable's list and `.a | .` is the fresh one `.a` built.
///
/// Deliberately *not* extended to assignment operands, which real yq's own comment names as the
/// guard's intended case (`(.foo = "bar"), (.thing = "cat")`): succinctly's assignments return an
/// independently-edited document rather than mutating one shared context, so collapsing the pair
/// would drop a write rather than de-duplicate one. That is a separate, larger divergence --
/// `yq '(.a.c = 1), (.b.c = 2)'` prints **one** document with both writes where succinctly prints
/// two with one each -- recorded in docs/compliance/yq/limitations.md rather than half-fixed here.
fn yq_union_list_identity(
    expr: &Expr,
    input: Option<YqUnionList>,
    own_variables: bool,
) -> Option<YqUnionList> {
    match expr {
        Expr::Identity => input,
        // #4183: `$name` hands back the list the variable is stored in, the same one every time it
        // is read in one context, so two reads of one name are one list to the pointer compare
        // (`[1] as $z | [$z, $z]` is `[[1]]`). A stage after the first of a pipe runs in a child
        // context, which copies every variable's list: `. | $z` is a fresh list, `$z | .` is the
        // variable's.
        Expr::Var(name) if own_variables => Some(YqUnionList::Variable(name.clone())),
        Expr::Paren(inner) => yq_union_list_identity(inner, input, own_variables),
        Expr::Pipe(stages) => {
            let mut list = input;
            for (i, stage) in stages.iter().enumerate() {
                list = yq_union_list_identity(stage, list, own_variables && i == 0);
            }
            list
        }
        _ => None,
    }
}

/// Which list a yq `,` operand evaluates to, when it is one the operand did not build (#4183).
#[derive(Clone, Debug, PartialEq, Eq)]
enum YqUnionList {
    /// The list the operand was handed.
    Input,
    /// The list a variable is stored in.
    Variable(String),
}

/// Parse a jq expression string into an AST.
///
/// # Examples
///
/// ```
/// use succinctly::jq::parse;
///
/// // Identity
/// let expr = parse(".").unwrap();
///
/// // Field access
/// let expr = parse(".foo").unwrap();
///
/// // Chained access
/// let expr = parse(".foo.bar[0]").unwrap();
///
/// // Iteration
/// let expr = parse(".items[]").unwrap();
///
/// // Comma (multiple outputs)
/// let expr = parse(".foo, .bar").unwrap();
///
/// // Array construction
/// let expr = parse("[.foo, .bar]").unwrap();
///
/// // Object construction
/// let expr = parse("{name: .name, age: .age}").unwrap();
/// ```
pub fn parse(input: &str) -> Result<Expr, ParseError> {
    parse_with_mode(input, ParserMode::Jq)
}

/// Parse a jq expression with a specific parser mode.
///
/// Use `ParserMode::Yq` to allow kebab-case identifiers like `.my-key`. In
/// `Yq` mode, jq-only builtins real yq's lexer rejects (`paths`, `getpath`,
/// `limit`, etc.) and generic postfix `?` (`length?`, `(.x)?`) are rejected;
/// use [`parse_with_mode_and_extensions`] to accept them (#1512, #3378).
pub fn parse_with_mode(input: &str, mode: ParserMode) -> Result<Expr, ParseError> {
    parse_with_mode_and_extensions(input, mode, false)
}

/// Parse a jq expression with a specific parser mode, optionally accepting
/// jq-only builtins and generic postfix `?` that real yq's lexer rejects
/// (`--jq-extensions`, #1512, #3378).
///
/// `jq_extensions` is ignored in `ParserMode::Jq`, which always accepts this
/// surface.
pub fn parse_with_mode_and_extensions(
    input: &str,
    mode: ParserMode,
    jq_extensions: bool,
) -> Result<Expr, ParseError> {
    let mut parser = Parser::with_mode_and_extensions(input, mode, jq_extensions);
    let result = parser.parse_expr().and_then(|expr| {
        // Ensure we consumed all input
        parser.skip_ws();
        if parser.is_eof() {
            Ok(if parser.mode == ParserMode::Yq {
                yq_finish_expr(expr)
            } else {
                expr
            })
        } else {
            Err(ParseError::new(
                format!("unexpected character '{}'", parser.peek().unwrap()),
                parser.pos,
            ))
        }
    });
    parser.finish_all(result).map_err(first_error)
}

/// Parse a complete jq program including module directives.
///
/// A jq program can optionally start with module directives:
/// - `module { metadata };` - module metadata declaration
/// - `import "path" as name;` - import a module with a namespace
/// - `include "path";` - include a module's definitions directly
///
/// Followed by the main expression (with optional function definitions).
///
/// # Examples
///
/// ```
/// use succinctly::jq::parse_program;
///
/// // Simple expression (no module directives)
/// let prog = parse_program(".foo").unwrap();
/// assert!(prog.module.is_none());
/// assert!(prog.imports.is_empty());
///
/// // With import directive
/// let prog = parse_program(r#"import "utils" as u; u::double"#).unwrap();
/// assert_eq!(prog.imports.len(), 1);
/// assert_eq!(prog.imports[0].path, "utils");
/// assert_eq!(prog.imports[0].alias, "u");
/// ```
pub fn parse_program(input: &str) -> Result<Program, ParseError> {
    parse_program_with_mode(input, ParserMode::Jq)
}

/// Parse a complete jq program with a specific parser mode.
///
/// Use `ParserMode::Yq` to allow kebab-case identifiers like `.my-key`. In
/// `Yq` mode, jq-only builtins real yq's lexer rejects (`paths`, `getpath`,
/// `limit`, etc.) and generic postfix `?` (`length?`, `(.x)?`) are rejected;
/// use [`parse_program_with_mode_and_extensions`] to accept them (#1512, #3378).
pub fn parse_program_with_mode(input: &str, mode: ParserMode) -> Result<Program, ParseError> {
    parse_program_with_mode_and_extensions(input, mode, false)
}

/// Parse a complete jq program with a specific parser mode, optionally
/// accepting jq-only builtins and generic postfix `?` that real yq's lexer
/// rejects (`--jq-extensions`, #1512, #3378).
///
/// `jq_extensions` is ignored in `ParserMode::Jq`, which always accepts this
/// surface.
pub fn parse_program_with_mode_and_extensions(
    input: &str,
    mode: ParserMode,
    jq_extensions: bool,
) -> Result<Program, ParseError> {
    parse_program_with_extra_shadowable_defs(input, mode, jq_extensions, &BTreeSet::new())
}

/// Parse a complete jq program, additionally treating every name in `extra`
/// as one a `def` in this program might shadow a builtin at (#2395).
///
/// [`parse_program`] and friends derive that set from `input` alone, which is
/// correct for a `def` written in the filter itself but blind to one that
/// arrives through `include` or `~/.jq`: those module bodies are separate
/// texts, loaded and inlined only *after* the main filter has been parsed.
/// Without their names, a call like `length` in `include "m"; length` lowers
/// straight to a builtin node and never becomes a call site the
/// scope-aware resolve pass could reconsider. The module loader collects the
/// names that will land unqualified in scope and passes them here.
///
/// `extra` is an over-approximation on the same terms as the parser's own
/// internal scan: a name that turns out not to be in scope at a given call
/// site costs one wasted double-parse there and never a wrong answer, since
/// [`resolve_func_calls`](crate::jq::resolve_func_calls) still decides
/// shadowing per call site. Widening the set is monotone for parsing too --
/// it can only add a fallback wrapper to a parse that already succeeded, or a
/// retry to one that already failed -- so this never rejects a program
/// [`parse_program_with_mode_and_extensions`] accepts.
///
/// # Examples
///
/// ```
/// use std::collections::BTreeSet;
/// use succinctly::jq::{parse_program_with_extra_shadowable_defs, ParserMode};
///
/// // `length` is not a def anywhere in this text, so the plain entry point
/// // lowers it to the builtin; naming it in `extra` defers the decision to
/// // the resolve pass instead.
/// let extra = BTreeSet::from(["length".to_string()]);
/// let prog = parse_program_with_extra_shadowable_defs(
///     r#"include "m"; length"#,
///     ParserMode::Jq,
///     false,
///     &extra,
/// )
/// .unwrap();
/// assert_eq!(prog.includes.len(), 1);
/// ```
pub fn parse_program_with_extra_shadowable_defs(
    input: &str,
    mode: ParserMode,
    jq_extensions: bool,
    extra: &BTreeSet<String>,
) -> Result<Program, ParseError> {
    parse_program_with_extra_shadowable_defs_all(input, mode, jq_extensions, extra)
        .map_err(first_error)
}

/// The error the single-error entry points return from [`Parser::finish_all`]'s list: the first,
/// which is the one they reported before jq's later ones were collected (#5510).
fn first_error(mut errors: Vec<ParseError>) -> ParseError {
    errors.swap_remove(0)
}

/// [`parse_program_with_extra_shadowable_defs`], reporting every compile error (#5510).
///
/// jq records each constant non-string object key as its own error and parses on, so
/// `{(0):1,(1):2}` is two and `{(0):1} )` is a key error and then the syntax error. The vector
/// is never empty and is in the order jq prints them; its first element is the error the
/// single-error entry points return.
pub fn parse_program_with_extra_shadowable_defs_all(
    input: &str,
    mode: ParserMode,
    jq_extensions: bool,
    extra: &BTreeSet<String>,
) -> Result<Program, Vec<ParseError>> {
    let parser = Parser::with_mode_extensions_and_extra_defs(input, mode, jq_extensions, extra);
    finish_program(parser)
}

/// [`parse_program_with_mode_and_extensions`] in yq mode, reading an object key written `~` as the
/// key `~` rather than the `null` the literal is (#8125): `{(~): 1}` is `{"~": 1}`, as in yq.
///
/// For a filter that [finds keys by their text](crate::jq::walk::yq_keys_are_found_by_text), and no
/// other: yq's key is still a null, which anything else can tell from the string `~` held here.
pub fn parse_program_spelling_yq_tilde_keys(
    input: &str,
    jq_extensions: bool,
) -> Result<Program, ParseError> {
    let mut parser = Parser::with_mode_extensions_and_extra_defs(
        input,
        ParserMode::Yq,
        jq_extensions,
        &BTreeSet::new(),
    );
    parser.spell_tilde_keys = true;
    finish_program(parser).map_err(first_error)
}

/// [`parse_program_with_mode_and_extensions`] in yq mode, with a metadata write behind a `select` as
/// stages (#7069): right only over a document with no alias or merge key, evaluated by itself.
#[doc(hidden)]
pub fn parse_yq_metadata_by_select(input: &str, extensions: bool) -> Result<Program, ParseError> {
    let mut parser = Parser::with_mode_and_extensions(input, ParserMode::Yq, extensions);
    parser.metadata_by_select = true;
    finish_program(parser).map_err(first_error)
}

/// [`parse_program_with_mode_and_extensions`] in yq mode, with a node's own key renamed beside
/// writes of literals (`with(.a; key = "q" | . = 3)`) and over the members of a collection
/// (`.m[] |= (key += "z")`), which that drops (#8132): only for a document with no merge key, where a
/// key rename can lose a merged member.
#[doc(hidden)]
pub fn parse_yq_own_key_writes(input: &str, extensions: bool) -> Result<Program, ParseError> {
    let mut parser = Parser::with_mode_and_extensions(input, ParserMode::Yq, extensions);
    parser.own_key_writes = true;
    finish_program(parser).map_err(first_error)
}

/// `expr` as the parser leaves a yq program that is `expr` and nothing else (#5828): an assignment
/// over a comma target that mixes value and key branches, split into its rename and its writes
/// (#8140). For a caller that takes a program down to one of its writes after parsing it.
#[doc(hidden)]
#[must_use]
pub fn yq_as_whole_program(expr: Expr) -> Expr {
    yq_split_whole_program(expr)
}

/// Parse the whole of `parser`'s input as one program.
fn finish_program(mut parser: Parser<'_>) -> Result<Program, Vec<ParseError>> {
    let result = parser.parse_program().and_then(|mut program| {
        // Ensure we consumed all input
        parser.skip_ws();
        if parser.is_eof() {
            if parser.mode == ParserMode::Yq {
                parser.refuse_yq_min_max_writes()?;
                program.expr = yq_finish_expr(program.expr);
                yq_settle_parent_steps(&mut program.expr, parser.yq_parent_bracket);
            }
            Ok(program)
        } else {
            Err(ParseError::new(
                format!("unexpected character '{}'", parser.peek().unwrap()),
                parser.pos,
            ))
        }
    });
    parser.finish_all(result)
}

#[cfg(test)]
mod tests;
