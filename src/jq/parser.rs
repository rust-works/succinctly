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

use super::eval::{
    apply_compare_op, arith_combine, contains_retrying_pattern_bind, is_pure_navigation,
    pattern_alternatives_var_names, try_compare_op, yields_at_most_one_value, yq_parse_int64,
    EvalError, EvalSemantics, JqSemantics, YqSemantics,
};
use super::eval_generic::{yq_has_flat_built_once_stage, yq_once_wrapper_body};
use super::expr::{
    ArithOp, ArithSettleMemo, AssignOp, Builtin, CompareOp, Expr, FormatType, FuncDefBound, Import,
    Include, Libm1, Libm2, Libm3, Literal, LoadKind, MergeFlags, MetaObject, MetaSlot, MetaValue,
    ModuleMeta, NumberKey, ObjectEntry, ObjectKey, Param, Pattern, PatternEntry, Program,
    SliceBoundKey, StringPart, TextCodec,
};
use super::value::{parse_i64_or_f64_in, NumberRepr, OwnedValue};
use super::walk::{any_subexpr, map_subexprs};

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

/// Whether `expr` binds `name` anew, so a `$name` inside it is not the loop variable.
fn rebinds_name(expr: &Expr, name: &str) -> bool {
    any_subexpr(expr, &mut |e| match e {
        Expr::As { var, .. } => var == name,
        Expr::AsPattern { patterns, .. }
        | Expr::Reduce { patterns, .. }
        | Expr::Foreach { patterns, .. } => pattern_alternatives_var_names(patterns)
            .iter()
            .any(|bound| bound == name),
        Expr::FuncDef { params, .. } => params.iter().any(|p| p.name() == name),
        _ => false,
    })
}

/// `update` with each `$name | READ` (READ a node-reading builtin, [`is_node_read`]) replaced by
/// `$bound | .[]`, `$bound` a variable of the READ's own holding all it outputs, the READ appended
/// to `reads` the first time it is met. A READ that outputs nothing (`key` of a root) then still
/// outputs nothing in the update.
fn replace_node_reads(update: &Expr, name: &str, reads: &mut Vec<(Builtin, String)>) -> Expr {
    if let Expr::Pipe(stages) = update {
        if let [Expr::Var(var), read @ Expr::Builtin(builtin), rest @ ..] = &stages[..] {
            if var == name && is_node_read(read) {
                let bound = match reads.iter().find(|(seen, _)| seen == builtin) {
                    Some((_, bound)) => bound.clone(),
                    None => {
                        let bound = format!("{name}\u{1}{}", reads.len());
                        reads.push((builtin.clone(), bound.clone()));
                        bound
                    }
                };
                let mut out = vec![Expr::Var(bound), Expr::Iterate];
                out.extend(rest.iter().map(|s| replace_node_reads(s, name, reads)));
                return Expr::pipe(out);
            }
        }
    }
    map_subexprs(update, &mut |e| replace_node_reads(e, name, reads))
}

/// yq's `SRC as $v ireduce (INIT; UPDATE)` binds `$v` to the node `SRC` selected, so `$v | path`,
/// `$v | key`, `$v | line` and the rest answer from where that node sits (#6088). The fold binds the
/// element's value instead, and `path` of a value is `[]`.
///
/// Each such read is taken where the node is still in hand: `SRC | [., READ, ...]` yields the
/// element and every READ the update makes of it, each collected as `[READ]`, `$v` is bound to the
/// first and each read to its own variable, and the update's `$v | READ` becomes that variable's
/// `.[]`. An update with no such read, a pattern that is not a single `$v`, and an update that
/// binds `$v` again anywhere are left as written.
#[inline(never)] // one rare call site (`ireduce`): out of line, so it does not grow the parser's inlined body (#6088)
fn bind_ireduce_node_reads(
    source: Expr,
    patterns: Vec<Pattern>,
    update: Expr,
) -> (Expr, Vec<Pattern>, Expr) {
    let [Pattern::Var(name)] = patterns.as_slice() else {
        return (source, patterns, update);
    };
    if rebinds_name(&update, name) {
        return (source, patterns, update);
    }
    let mut reads: Vec<(Builtin, String)> = Vec::new();
    let replaced = replace_node_reads(&update, name, &mut reads);
    if reads.is_empty() {
        return (source, patterns, update);
    }
    let mut tuple = vec![Expr::Identity];
    tuple.extend(
        reads
            .iter()
            .map(|(read, _)| Expr::Array(Box::new(Expr::Builtin(read.clone())))),
    );
    let source = Expr::pipe(vec![
        Expr::Paren(Box::new(source)),
        Expr::Array(Box::new(Expr::comma(tuple))),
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

/// yq's `...` read as a value (#7069): the node, then for a mapping each key before its value (a key is a
/// string node and has no children) and for a sequence each element, depth first. `[...] | length` is 7 over
/// `a:` / `  b: x` / `  c: y`, where `[..] | length` is 4. Spelled with `recurse`, which yq's own syntax does not
/// have (the text is read as jq, whose `type` answers yq's tags when the run is a yq one), so it takes a
/// position's value as `..` does, and the key nodes are the strings of `to_entries`: what a key node carries
/// beyond its text (a style, a comment, its path) is not there, and a value that is an alias is walked into
/// where yq stops. Each entry's key and value are spelled `[.key, .value][]`, not as a union: the
/// pair belongs to one entry, and a yq union after the fan-out over `to_entries` would run
/// branch-major over every entry (#8111), all the keys before all the values.
fn recursive_descent_with_keys_walk(at: usize) -> Result<Expr, ParseError> {
    const WALK: &str = "recurse(if type == \"!!map\" then (to_entries[] | [.key, .value][]) \
                        elif type == \"!!seq\" then .[] else empty end)";
    parse_with_mode(WALK, ParserMode::Jq)
        .map(|walk| Expr::Paren(Box::new(walk)))
        .map_err(|error| ParseError::new(format!("`...`: {error}"), at))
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

/// Whether `var` is a synthetic first-node key-context variable created by [`yq_first_node_key`]
/// (#8439, #8491).
pub fn is_yq_key_context_var(var: &str) -> bool {
    var.starts_with(YQ_KEY_CONTEXT_PREFIX)
}

/// Whether `key` reads a node's position or cursor metadata (`key`, `path`, `parent`, `parent(n)`,
/// `line`, `anchor`, ...): binding the first node into a variable drops slice/cursor metadata, so
/// such keys stay per-node rather than taking [`yq_first_node_key`] (#8489, #8491).
fn yq_key_reads_node_metadata(key: &Expr) -> bool {
    any_subexpr(key, &mut |e| {
        is_node_read(e) || matches!(e, Expr::Builtin(Builtin::ParentN(_)))
    })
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
    if !prefix.iter().any(yq_may_answer_several)
        || key.is_yq_wildcard_key()
        || yq_key_reads_node_metadata(&key)
        || super::eval_generic::yq_key_reads_no_input(&key)
    {
        return key;
    }
    if !prefix.iter().all(yq_runs_twice) {
        return yq_cannot_run_twice_error();
    }
    let mut first = Expr::FirstExpr(Box::new(Expr::pipe(prefix.to_vec())));
    let field = match super::eval::unwrap_paren(target) {
        Expr::Field(name) => Some(name),
        Expr::Optional(inner) => match super::eval::unwrap_paren(inner) {
            Expr::Field(name) => Some(name),
            _ => None,
        },
        _ => None,
    };
    if let Some(name) = field.filter(|name| super::eval_generic::yq_key_may_see(&key, name)) {
        let create = Expr::Update {
            path: Box::new(Expr::Field(name.clone())),
            filter: Box::new(Expr::Identity),
        };
        let created = Expr::FirstExpr(Box::new(Expr::Comma(vec![
            Expr::Optional(Box::new(create)),
            Expr::Identity,
        ])));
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

/// Prepend an outer fan-out `prefix` inside a synthetic key-context initializer built by
/// [`yq_first_node_key`] (#8491): `first(Q)` becomes `first(P | Q)`, and `first(Q) | created`
/// becomes `first(P | Q) | created`.
fn yq_prepend_prefix_to_first(prefix: &[Expr], first: Expr) -> Expr {
    match first {
        Expr::FirstExpr(inner) => {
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
                let s = if sub_prefix.iter().any(yq_may_answer_several) && yq_stage_has_list_key(&s)
                {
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
) {
    if stages.len() < 2 {
        return;
    }
    let head = core::mem::replace(&mut stages[0], Expr::Identity);
    stages[0] = yq_peel_key_context_as(head, contexts);
    let mut prefix = Vec::with_capacity(stages.len());
    yq_advance_pipe_prefix(&mut prefix, &stages[0], env_args_pseudo);
    for stage in &mut stages[1..] {
        if prefix.iter().any(yq_may_answer_several) && yq_stage_has_list_key(stage) {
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
/// Whether a yq computed key is parsed as it was before #8439: its target the whole chain before
/// the bracket, read over the chain's input, with no first-node binding ([`yq_first_node_key`]).
///
/// yq reads a key over the whole context list, which under `--eval-all` over several documents is
/// every document's nodes; reading it per document, over the context of the last field step or the
/// first node of each document's own fan-out, can index one document by a key yq takes from
/// another, so such a run keeps main's reading (#8497). The CLI re-parses the program inside this
/// scope, and the evaluator holds it over the run, for `eval`'s text.
#[cfg(any(feature = "std", test))]
pub(crate) mod yq_main_key_reading {
    use std::cell::Cell;

    thread_local! {
        static ACTIVE: Cell<bool> = const { Cell::new(false) };
    }

    pub(crate) fn active() -> bool {
        ACTIVE.with(Cell::get)
    }

    /// Restores the previous setting when dropped.
    pub struct Guard(bool);

    impl Drop for Guard {
        fn drop(&mut self) {
            ACTIVE.with(|active| active.set(self.0));
        }
    }

    pub(crate) fn enter(on: bool) -> Guard {
        Guard(ACTIVE.with(|active| active.replace(on)))
    }
}

#[cfg(not(any(feature = "std", test)))]
pub(crate) mod yq_main_key_reading {
    pub(crate) fn active() -> bool {
        false
    }

    pub struct Guard;

    pub(crate) fn enter(_on: bool) -> Guard {
        Guard
    }
}

/// The scope [`enter_yq_main_key_reading_scope`] opens; dropping it closes the scope.
pub struct YqMainKeyReadingScope(#[allow(dead_code)] yq_main_key_reading::Guard);

/// Parse yq computed keys as before #8439 while the returned scope lives, when `on`.
///
/// Each key's target is then the whole chain before its bracket, with no first-node binding. It is
/// for a program run under `--eval-all` over several documents, where yq reads every key over the
/// whole document list (#8497).
pub fn enter_yq_main_key_reading_scope(on: bool) -> YqMainKeyReadingScope {
    YqMainKeyReadingScope(yq_main_key_reading::enter(on))
}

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
            // A key that reads no input reads the same over any context, so it keeps the whole
            // chain as its target, as main did: no pipe stage per traversal.
            // Under `--eval-all` over several documents the key reads as it did before #8439
            // ([`yq_main_key_reading`]): over the chain's input, with no first-node binding.
            let from = if yq
                && (yq_main_key_reading::active()
                    || crate::jq::eval_generic::yq_key_reads_no_input(&key))
            {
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

/// Whether the brackets written right after `term` are marked as yq's dotless traversal (#8053,
/// [`Expr::yq_dotless_bracket_of`]): after a collection, an object, a variable, or parentheses
/// around a literal, a union, a binding, a collection, an object or a variable. Not after a path or
/// a call, which never re-emit over an empty context, nor after a pipe in parentheses, whose stages
/// the empty-stage rule reads as stages of the pipe around it.
fn yq_marks_dotless_brackets_after(term: &Expr) -> bool {
    let mut inner = term;
    while let Expr::Paren(paren) = inner {
        inner = paren;
    }
    match inner {
        Expr::Array(_) | Expr::Object(_) | Expr::Var(_) => true,
        Expr::Literal(_) | Expr::Comma(_) | Expr::As { .. } => !core::ptr::eq(inner, term),
        _ => false,
    }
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
/// builder is left two nodes, its words for which are these. `position` is the `-`'s.
#[cold]
#[inline(never)]
fn yq_adjacent_negative_number(position: usize) -> ParseError {
    ParseError::new("bad expression, please check expression syntax", position)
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
    out.extend(core::iter::repeat('\\').take(left.div_ceil(2)));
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
    n >= 1 && (n / 2) % 2 == 0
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
                    Some(b')') if run.div_ceil(2) % 2 == 0 => {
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
                        Some(b')') if run.div_ceil(2) % 2 == 0 => {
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

/// `with(PATH; UPDATE)` once its arguments are read: a metadata assignment in the update is a stage
/// of the filter, with `PATH` ahead of it (#7069), and any other update is `PATH |= effect`
/// ([`with_update_effect`]). Out of line, like [`Parser::finish_update`], to keep the frame of
/// `parse_with_expr`, which sits in the grammar's recursion, as it was.
#[inline(never)]
fn finish_with(path: Expr, update: &Expr) -> Expr {
    if let Some(stages) = with_meta_stages(&path, update) {
        return stages;
    }
    let filter = with_update_effect(update);
    Expr::Update {
        path: Box::new(path),
        filter: Box::new(filter),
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
/// of the filter, and not inside the body of an update. Only a body that this can state as stages
/// is rewritten: each stage is a metadata assignment, an `=` or a `|=` whose right side is a literal
/// (read against the node the body runs on, so any other right side would read a different node
/// once `PATH` is in front), or `.`. `PATH` has to be navigation with no comma. `None` for any
/// other body (it keeps the update), and for one with no metadata assignment in it.
fn with_meta_stages(path: &Expr, body: &Expr) -> Option<Expr> {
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
    if !is_navigation_expr(path) || !names_one_node_or_many(path) {
        return None;
    }
    let mut stages = Vec::new();
    stages_of(body, &mut stages);
    // One flat pipe of steps, as the parser reads `.a.b.c` (`.a[0]` then `.x` is `.a[0].x`).
    let under = |target: &Expr| {
        let mut steps = Vec::new();
        for part in [path, target] {
            match part {
                Expr::Identity => {}
                Expr::Pipe(inner) => steps.extend(inner.iter().cloned()),
                other => steps.push(other.clone()),
            }
        }
        // `path` is navigation, so there is at least one step.
        Expr::pipe(steps)
    };
    let mut rewritten = Vec::with_capacity(stages.len());
    let mut writes_metadata = false;
    for stage in stages {
        match stage {
            Expr::Identity => {}
            Expr::MetaAssign {
                target,
                slot,
                value,
                is_update,
            } if *slot != MetaSlot::KeyName && is_plain_literal(value) => {
                writes_metadata = true;
                rewritten.push(Expr::MetaAssign {
                    target: Box::new(under(target)),
                    slot: *slot,
                    value: value.clone(),
                    is_update: *is_update,
                });
            }
            Expr::Assign {
                path: target,
                value,
            } if is_plain_literal(value) => {
                rewritten.push(Expr::Assign {
                    path: Box::new(under(target)),
                    value: value.clone(),
                });
            }
            Expr::Update {
                path: target,
                filter,
            } if is_plain_literal(filter) => {
                rewritten.push(Expr::Update {
                    path: Box::new(under(target)),
                    filter: filter.clone(),
                });
            }
            _ => return None,
        }
    }
    writes_metadata.then(|| Expr::pipe(rewritten))
}

/// What yq's `with(path; update)` keeps of `update` (#4206): the in-place changes its assignments
/// make, applied to the node `path` names, and nothing else. yq runs `update` with each node as
/// its context and discards the value of whatever is not an assignment, so `. = 2 | . + 1`
/// leaves the node `2`, `.c = 2, .d = 3` applies both, and `select(.a == 2) | .b = 9` writes only
/// where the select passes. The result is an expression that takes the node and answers it
/// changed:
///
/// - an assignment is itself, and so is a `del(...)` or `delpaths(...)` (#6840), which changes the
///   node in place;
/// - a comma applies each part in turn;
/// - `select(f) | rest` is `if f then <rest> else . end`, so a failing select leaves the node;
/// - a navigation then `rest` (`.b | .c = 1`, `.[] | select(..) | ..`) is `nav |= <rest>`, which
///   writes through to the document, creating a missing path as yq does;
/// - an assignment then `rest` runs `rest` on the changed node;
/// - anything else (a value-producing stage, whose output yq discards) is `.`.
fn with_update_effect(update: &Expr) -> Expr {
    match update {
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. } => update.clone(),
        // #6840: a delete changes the node in place, as an assignment does (`with(.a; del(.x))`
        // removes `x`), so it is kept and not evaluated for its discarded value.
        Expr::Builtin(Builtin::Del(_) | Builtin::DelPaths(_)) => update.clone(),
        Expr::Paren(inner) => with_update_effect(inner),
        Expr::Comma(items) => Expr::pipe(items.iter().map(with_update_effect).collect()),
        Expr::Pipe(stages) => with_update_pipe_effect(stages),
        // `SRC as $v | rest`: the binding is kept, and `rest` contributes its changes (`.b as $v |
        // .z = $v` writes `z`), once for each value of SRC (#7094); SRC itself is evaluated, so
        // its errors still count.
        Expr::As { expr, var, body } => with_binding_effect(expr, var, with_update_effect(body)),
        discarded => with_discarded_stage(discarded),
    }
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
/// .y += [$v]`) is seen there and not here, and a boxed value loses its comment and tag (#5429):
/// both are in `limitations.md`. Each value is one step of the fold, and a yq-mode step that is a
/// plain `=` of a scalar onto a field is answered on the owned node (#7108); any other effect
/// re-indexes the node it updates at every step, so many values in a large node cost their
/// product, and a fold with no binding in its step would need the effect written twice.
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
        | Expr::Builtin(Builtin::Del(_) | Builtin::DelPaths(_)) => true,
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

/// [`with_update_effect`] for the stages of a pipe: the first decides what the rest runs on.
fn with_update_pipe_effect(stages: &[Expr]) -> Expr {
    let Some((head, rest)) = stages.split_first() else {
        return Expr::Identity; // patchcov: coverage tolerate-line reason="unreachable: a parsed Pipe always has at least two stages (#4206)"
    };
    if rest.is_empty() {
        return with_update_effect(head);
    }
    match head {
        Expr::Builtin(Builtin::Select(condition)) => Expr::If {
            cond: condition.clone(),
            then_branch: Box::new(with_update_pipe_effect(rest)),
            else_branch: Box::new(Expr::Identity),
        },
        Expr::Paren(inner) if !matches!(**inner, Expr::Comma(_)) => {
            let mut stages = vec![(**inner).clone()];
            stages.extend_from_slice(rest);
            with_update_pipe_effect(&stages)
        }
        head if is_with_write_expr(head) => Expr::pipe(vec![
            with_update_effect(head),
            with_update_pipe_effect(rest),
        ]),
        head if is_navigation_expr(head) => Expr::Update {
            path: Box::new(head.clone()),
            filter: Box::new(with_update_pipe_effect(rest)),
        },
        // A value-producing head: yq discards its value and still evaluates it; the stages
        // after it run on its (discarded) output, so they are not evaluated here.
        head => with_discarded_stage(head),
    }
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

/// Whether `expr` is an in-place write of a `with` update: an assignment (`=`, `|=`, `op=`, `//=`)
/// or a delete (`del`, `delpaths`, #6840), alone or comma'd or piped with others, or behind a
/// binding (#7068). It reads every branch of a comma, where [`answers_the_node`] reads the first.
/// Not
/// `eval::is_assignment_expr`, whose answer serves the evaluator's own analyses and so has to
/// stay what they need.
fn is_with_write_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. } => true,
        // #6840: `del` and `delpaths` write in place like an assignment (see `with_update_effect`).
        Expr::Builtin(Builtin::Del(_) | Builtin::DelPaths(_)) => true,
        Expr::Paren(inner) => is_with_write_expr(inner),
        // A binding around writes writes in place (`(.x as $v | .y = $v) | .z = 2` writes `y`
        // and `z`, as yq does; #7068's rewritten `//` updates are such bindings).
        Expr::As { body, .. } => is_with_write_expr(body),
        Expr::Comma(items) => !items.is_empty() && items.iter().all(is_with_write_expr),
        Expr::Pipe(stages) => !stages.is_empty() && stages.iter().all(is_with_write_expr),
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
        Expr::Literal(literal) => Some(OwnedValue::from(literal.clone())),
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
                if previous.map_or(true, |p| "([{,:;|=!<>+-*/%".contains(p)) {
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
                .map(|(key, value)| (key.clone(), meta_from_owned(value)))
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
            .map_or(true, |c| !is_ident_continue(c) && !is_ident_start_char(c));
        let after_ok = input[end..]
            .chars()
            .next()
            .map_or(true, |c| !is_ident_continue(c));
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
/// (#3085) -- #3107 was the reporter side (`jq_runner.rs`'s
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

/// The seven yq metadata-assignment keywords (#798): `PATH <slot> = value` /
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

/// Whether `stage` is a bare `$name`, or a pipe or parenthesised pipe that starts with one
/// (`$v`, `($v)`, `$v | keys`, `$v.a`). `$ENV` and `$ARGS` are not variables of yq's, so under
/// `--jq-extensions` (`env_args_pseudo`), where they are jq's environment and arguments objects,
/// they are left out; without it they are names like any other (#7616: `1 as $ENV | (1, 2) | $ENV`
/// is one `1` in yq).
fn yq_stage_head_var(stage: &Expr, env_args_pseudo: bool) -> bool {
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
/// `A | B | C`), in order, until `visit` answers `true`; whether it did. The one definition of a
/// flat stage list, which [`yq_splice_stage`] collects and [`yq_once_wrapper_splits`] scans.
fn yq_visit_flat_stages(stage: &Expr, visit: &mut dyn FnMut(&Expr) -> bool) -> bool {
    match stage {
        // `((A | B))` is `A | B` too, however many parentheses stand around it.
        Expr::Paren(inner) if matches!(super::eval::unwrap_paren(inner), Expr::Pipe(_)) => {
            yq_visit_flat_stages(inner, visit)
        }
        Expr::Pipe(inner) => inner.iter().any(|stage| yq_visit_flat_stages(stage, visit)),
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
        Expr::Pipe(stages) => stages
            .iter()
            .any(|stage| has_flat_once_stage(stage, env_args_pseudo)),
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
        let at = prefix
            .iter()
            .position(|stage| matches!(stage, Expr::RecursiveDescent))?;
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
    // was, and the value writes then answer what the target answered before the split.
    let mut stages = vec![Expr::MetaAssign {
        target: Box::new(Expr::Pipe(
            vec![Expr::Comma(keys), Expr::Builtin(Builtin::Key)].into(),
        )),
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
fn yq_var_stage_once(stages: Vec<Expr>, env_args_pseudo: bool) -> Expr {
    // A nested pipe is the same stages spliced in (`A | (B | $v)` is `A | B | $v`), so the variable
    // is found wherever it stands; a pipe with none is returned as it was parsed.
    if !stages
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
            || yq_once_wrapper_splits(&flat[i], env_args_pseudo))
            && !flat[..i].iter().all(yq_stage_single_valued)
    }) else {
        return Expr::pipe(stages);
    };
    let mut prefix = flat;
    let mut rest = prefix.split_off(at);
    // A `with_dtf` whose once-stage comes after other stages (#8028) is cut there: the stages
    // before it join the prefix, which runs over every node, and the rest is the once-stage.
    if let Some((before, after)) = yq_once_wrapper_split(&rest[0], env_args_pseudo) {
        prefix.push(before);
        rest[0] = after;
    }
    let mut out = Vec::with_capacity(rest.len() + 1);
    out.push(Expr::Reduce {
        input: Box::new(yq_var_stage_once(prefix, env_args_pseudo)),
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
    let has_list_key = !yq_main_key_reading::active() && yq_stage_has_list_key(body);
    let owned_by_the_list = has_flat_union(body)
        || yq_has_flat_built_once_stage(body)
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
    match super::eval::unwrap_paren(body) {
        Expr::Pipe(inner) => stages.extend(inner.iter().cloned()),
        _ => stages.push((**body).clone()),
    }
    let mut contexts = Vec::new();
    if !yq_main_key_reading::active() {
        yq_first_node_pipe(&mut stages, &mut contexts, next_var, env_args_pseudo);
    }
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
const VAR_WRITE_INPUT: &str = "#in";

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
                _ => None,
            }
        }
        _ => None,
    }
}

/// A write through a variable, apart from its path (#2643).
enum VarWrite {
    Assign(Expr),
    Compound(AssignOp, Expr),
    Alternative(Expr),
    Update(Expr),
    Delete,
}

impl VarWrite {
    /// The write stage that is a var-rooted write, and its path after the variable. A bare
    /// `del($y)` is not one: yq deletes the node `$y` was bound to from its live parent, which is
    /// not a write to the copy and keeps its own rule.
    fn of(stage: &Expr, var: &str) -> Option<(Expr, Self)> {
        let mut stage = stage;
        while let Expr::Paren(inner) = stage {
            stage = inner;
        }
        match stage {
            Expr::Assign { path, value } => {
                Some((var_write_tail(path, var)?, Self::Assign((**value).clone())))
            }
            Expr::CompoundAssign { op, path, value } => Some((
                var_write_tail(path, var)?,
                Self::Compound(*op, (**value).clone()),
            )),
            Expr::AlternativeAssign { path, value } => Some((
                var_write_tail(path, var)?,
                Self::Alternative((**value).clone()),
            )),
            Expr::Update { path, filter } => {
                Some((var_write_tail(path, var)?, Self::Update((**filter).clone())))
            }
            Expr::Builtin(Builtin::Del(path)) => match var_write_tail(path, var)? {
                Expr::Identity => None,
                tail => Some((tail, Self::Delete)),
            },
            _ => None,
        }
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
            Expr::Pipe(nested) => flatten_var_write_stages(nested, out),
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
        Expr::Pipe(stages) => stages.to_vec(),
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
                    Expr::Pipe(stages) => stages.to_vec(),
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
        let mut shadowable_defs = collect_def_names(input);
        shadowable_defs.extend(extra.iter().cloned());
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
            in_path_arg: 0,
            last_primary_ended_generic_optional: false,
            yq_minus_owner: None,
            yq_op_at: 0,
            last_semicolon_end: 0,
            yq_forty_op: None,
            in_yq_forty_rhs: false,
            yq_forty_saw_as: false,
            yq_key_context_seq: 0,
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
            return Err(ParseError::new(
                format!(
                    "strconv.ParseInt: parsing \"{}\": value out of range",
                    &spelled[2..]
                ),
                start,
            ));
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
                                current_literal.extend(core::iter::repeat('\\').take(run / 4));
                                self.parse_interpolation_slot(&mut parts, &mut current_literal)?;
                            } else {
                                // Text: the run and the `(` stay, by the count yq keeps (#7063).
                                let kept = if interpolations_closed {
                                    yq_backslashes_kept(run)
                                } else {
                                    yq_backslashes_kept_in_a_string_that_skips_interpolation(run)
                                };
                                current_literal.extend(core::iter::repeat('\\').take(kept));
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
            return Ok(Expr::Literal(Literal::String(current_literal.into())));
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
    /// space just read, and any more): the rest of the program, quoted as Go's `%q` quotes it.
    fn invalid_input_text_after_spaces(&mut self) -> ParseError {
        let at = self.pos;
        while self.peek() == Some(' ') {
            self.next();
        }
        let rest = &self.input[self.pos..];
        let mut quoted = String::from("\"");
        for c in rest.chars() {
            match c {
                '"' => quoted.push_str("\\\""),
                '\\' => quoted.push_str("\\\\"),
                '\n' => quoted.push_str("\\n"),
                '\t' => quoted.push_str("\\t"),
                '\r' => quoted.push_str("\\r"),
                // Go's `%q` writes the other ASCII controls as `\xNN`.
                c if c < ' ' || c == '\x7f' => quoted.push_str(&format!("\\x{:02x}", c as u32)),
                other => quoted.push(other),
            }
        }
        quoted.push('"');
        ParseError::new(format!("lexer: invalid input text {quoted}"), at)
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
                // not the `null` the literal resolves to, so `.m[~]` is the bracket `.m["~"]`, and
                // `.m[Null]` is `.m["Null"]` (#8182).
                let key = match self.spelled_nulls.get(spelled_before) {
                    Some(&spelling)
                        if self.mode == ParserMode::Yq && Self::is_null_literal_key(&key) =>
                    {
                        Expr::Literal(Literal::String(spelling.into()))
                    }
                    _ => key,
                };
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
                    // #3374: a wildcard key is a generator over the matching keys.
                    Some(Expr::Field(name))
                        if self.mode == ParserMode::Yq && Expr::is_yq_key_pattern(&name) =>
                    {
                        Bracket::Dynamic {
                            key: Expr::yq_wildcard_keys(&name),
                            optional: false,
                        }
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
                    None => Bracket::Dynamic {
                        key,
                        optional: false,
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
        let first = self.parse_pipe_no_comma_with_booleans()?;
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
        let value = self.parse_object_value();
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
    /// of `spellings` it took. All of them or none, and only in an object every computed key of
    /// which is nothing but literals: beside a key whose null still spells `null` (one read at run
    /// time, or a `null` in a key with a `~`, `(~, null)`), a key `~` can make two members where
    /// one was before and yq has one.
    fn spell_tilde_entries(
        entries: &mut [ObjectEntry],
        tilde_entries: &[(usize, Range<usize>)],
        spellings: &[&str],
    ) {
        let literal_keys = entries.iter().all(|entry| match &entry.key {
            ObjectKey::Literal(_) => true,
            ObjectKey::Expr(key) => Self::null_literal_count(key).is_some(),
            ObjectKey::Bare => false,
        });
        // Whether no `null` of a key that took a `~` was written `null`.
        let all_tildes = tilde_entries
            .iter()
            .all(|(index, tildes)| match &entries[*index].key {
                ObjectKey::Expr(key) => Self::null_literal_count(key) == Some(tildes.len()),
                ObjectKey::Literal(_) | ObjectKey::Bare => false,
            });
        if !literal_keys || !all_tildes {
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
            Expr::Paren(inner) => Self::spell_null_literals_as_tilde(inner, spelled),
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
                    let start = self.pos;
                    self.next();
                    // yq's `...` (#2796) is `..` that also visits mapping keys. A metadata assignment
                    // can use the key nodes (`... comments = ""`), so it parses as that target. Anywhere
                    // else it is the walk itself (#7069): the node, then each mapping key before its value
                    // and each sequence element, so `[...] | length` counts the keys too.
                    if self.mode == ParserMode::Yq && self.peek() == Some('.') {
                        self.next();
                        self.skip_ws();
                        self.last_primary_is_term = true;
                        if self.peeks_meta_op_keyword_then_assign() {
                            return Ok(Expr::RecursiveDescentWithKeys);
                        }
                        return recursive_descent_with_keys_walk(start.saturating_sub(1));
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
                    self.zero_arity_or_wrong_arity_call(
                        keyword_start,
                        Some(name),
                        Expr::Builtin(Builtin::TextCodec(codec)),
                    )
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
            ("to_xml", TextCodec::ToXml)
        } else {
            return None;
        };
        (!self.shadowable_defs.contains(found.0)).then_some(found)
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
        // The `(` must follow the name directly: yq reads `to_json (2)` as `to_json` and a stray
        // parenthesised `2`, and rejects it.
        let indent = if self.peek() == Some('(') {
            self.next();
            // No whitespace inside the parentheses either: `to_json( 2 )` is `bad expression`.
            let digits_start = self.pos;
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.next();
            }
            let digits = &self.input[digits_start..self.pos];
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
        };
        Ok(Expr::Format(match (json, indent) {
            (true, n) => FormatType::YqJson(n.unwrap_or(2)),
            (false, None) => FormatType::Yaml,
            (false, Some(n)) => FormatType::YqYaml(n),
        }))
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
            slot: MetaSlot::Anchor,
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
        // #5460: a path argument, so a kept key after a `+`/`*` head reads as the step it was.
        let path = Self::fold_sum_or_merge_key(self.parse_expr()?);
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
        Ok(finish_with(path, &update))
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
                _ => return self.wrong_arity_or_expect(start_pos, ')', args),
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
    /// `rewrite_namespaced_calls`'s (`jq_runner.rs`) join for the same call.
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
        // `expect` is guaranteed to fail: every caller checks
        // `peek() != Some(expected)` before calling. Mapped rather than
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
            self.skip_ws();
            if self.peek() == Some('(') {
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
            self.skip_ws();
            if self.peek() == Some('(') {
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
            self.skip_ws();
            if self.peek() == Some('(') {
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
        if self.mode == ParserMode::Yq {
            if self.matches_keyword("to_number") {
                self.consume_keyword("to_number");
                return Ok(Some(Builtin::ToNumber));
            }
            if self.matches_keyword("from_json") {
                self.consume_keyword("from_json");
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
            self.consume_keyword("explode");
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
            self.skip_ws();
            if self.peek() == Some('(') {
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
            self.skip_ws();
            if self.peek() == Some('(') {
                // parent(n) - nth parent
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
            let arg = self.parse_required_single_arg(keyword_start);
            self.keep_bracket_keys = outer;
            // #5460: a `del()` argument is a path, so a key kept as computed after a `+`/`*`
            // head reads as the path step it was before it was kept.
            let yq = self.mode == ParserMode::Yq;
            return Ok(arg?.map(|path| {
                Builtin::Del(Box::new(if yq {
                    Self::fold_sum_or_merge_key(path)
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
            Ok(expr)
        }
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

    fn parse_postfix(&mut self, mut expr: Expr) -> Result<Expr, ParseError> {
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
                    let bracket =
                        self.parse_index_bracket_with_optional(if dotted { "." } else { "" })?;
                    let bracket = self.keep_string_key_after_sum_or_merge(&chain, bracket);
                    match bracket {
                        Bracket::Static(bracket) if dotless && !yq_bracket_iterates(&bracket) => {
                            chain.push(Expr::yq_dotless_bracket_of(bracket));
                        }
                        bracket => {
                            // A computed key takes the chain as its target, and `[]` is the splat
                            // the mark would make of it anyway (the routes that read `[...][]`
                            // keep it), so either ends the run.
                            dotless = false;
                            push_bracket_from(
                                &mut chain,
                                segment,
                                bracket,
                                yq,
                                &mut contexts,
                                &mut self.yq_key_context_seq,
                            );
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
                return Err(yq_adjacent_negative_number(self.pos));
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
        let mut operands = vec![self.parse_operand()?];
        let mut links = Vec::new();
        let mut claimed = false;
        while let Some(link) = self.take_yq_arithmetic_op()? {
            if matches!(link, YqArithLink::MulAssign(_))
                && operands
                    .last()
                    .is_some_and(|left| left.key_node_prefix().is_some())
            {
                self.release_yq_minus_owner(claimed);
                return Err(ParseError::new(
                    "(PATH | key) can only be assigned with = or |= (#6089)",
                    self.yq_op_at,
                ));
            }
            if links.is_empty() {
                claimed = self.claim_yq_minus_owner(YqMinusOwner::Token(self.yq_op_at));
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
    fn parse_comparison_rest(&mut self, left: Expr, op: CompareOp) -> Result<Expr, ParseError> {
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

        self.skip_ws();
        let claimed = self.claim_yq_minus_owner(YqMinusOwner::Named(keyword));
        let value = self.parse_yq_forty_group_operand();
        self.release_yq_minus_owner(claimed);
        let value = value?;
        self.yq_forty_op = Some(forty_op);
        let target = Self::fold_sum_or_merge_key(left);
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
            self.parse_yq_forty_group_operand_inner(track_as)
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
    fn parse_yq_comparison_tail(&mut self, left: Expr, op: CompareOp) -> Result<Expr, ParseError> {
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
    /// the first stage of a longer path (`(A + B)["k"].x`, `(A + B)["k"][0]`).
    fn fold_sum_or_merge_key(left: Expr) -> Expr {
        match left {
            Expr::IndexExpr { target, key } if target.is_sum_or_merge() => {
                match Self::path_step_of_kept_key(&key) {
                    Some(step) => Expr::pipe(vec![*target, step]),
                    None => Expr::IndexExpr { target, key },
                }
            }
            Expr::Pipe(stages) => {
                let mut folded = stages.to_vec();
                let head = folded.remove(0);
                folded.insert(0, Self::fold_sum_or_merge_key(head));
                Expr::pipe(folded)
            }
            Expr::Paren(inner) => Expr::Paren(Box::new(Self::fold_sum_or_merge_key(*inner))),
            Expr::Comma(items) => {
                Expr::Comma(items.into_iter().map(Self::fold_sum_or_merge_key).collect())
            }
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
    ///   `=` and `|=` rename the key ([`Self::assign_or_rename_key`]).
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
        if self.mode == ParserMode::Yq && left.key_node_prefix().is_some() {
            return Err(ParseError::new(
                "(PATH | key) can only be assigned with = or |= (#6089)",
                self.pos,
            ));
        }
        Ok(())
    }

    /// The `=` / `|=` node for `left`: in yq mode a target spelled `(PATH | key)` renames the key of
    /// the member `PATH` names (#6089), and is a [`Expr::MetaAssign`] of [`MetaSlot::KeyName`]; any
    /// other target is an ordinary [`Expr::Assign`] / [`Expr::Update`]. Out of line so the recursive
    /// assignment parser keeps one `Expr`-sized local.
    fn assign_or_rename_key(&self, left: Expr, value: Expr, is_update: bool) -> Expr {
        let target = Self::fold_sum_or_merge_key(left);
        if self.mode == ParserMode::Yq && target.key_node_prefix().is_some() {
            return Expr::MetaAssign {
                target: Box::new(target),
                slot: MetaSlot::KeyName,
                value: Box::new(value),
                is_update,
            };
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
    fn compound_assign(&self, op: AssignOp, left: Expr, value: Expr) -> Expr {
        let target = Self::fold_sum_or_merge_key(left);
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
            if let Some(stages) = with_meta_stages(&left, &filter) {
                return stages;
            }
            update_body_effect(&filter).unwrap_or(filter)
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
                path: Box::new(Self::fold_sum_or_merge_key(left)),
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
                return Ok(self.shadowed_update_assignment(self.compound_assign(op, left, value)));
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
        let (expr, patterns, update) = bind_ireduce_node_reads(expr, patterns, update);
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
        push_pipe_stage(&mut exprs, first, yq);
        let claimed = self.claim_yq_minus_owner(YqMinusOwner::Named("|"));

        while self.peek() == Some('|') {
            self.next();
            self.skip_ws();
            let stage = self.parse_binding()?;
            push_pipe_stage(&mut exprs, stage, yq);
            self.skip_ws();
        }
        self.release_yq_minus_owner(claimed);

        if self.mode == ParserMode::Yq {
            let mut contexts = Vec::new();
            if !yq_main_key_reading::active() {
                yq_first_node_pipe(
                    &mut exprs,
                    &mut contexts,
                    &mut self.yq_key_context_seq,
                    self.jq_extensions,
                );
            }
            let mut expr = if self.in_path_arg == 0 {
                yq_var_stage_once(yq_assign_after_descent(exprs), self.jq_extensions)
            } else {
                Expr::pipe(exprs)
            };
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

    // =========================================================================
    // Module System Parsing
    // =========================================================================

    /// Parse a complete program including module directives.
    fn parse_program(&mut self) -> Result<Program, ParseError> {
        let mut program = Program::default();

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
                .map(|(key, value)| (key.clone(), meta_from_owned(value)))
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
        // -- the same form `rewrite_namespaced_calls` (jq_runner.rs) joins an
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
                yq_split_whole_program(expr)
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
/// For a filter that [only reads and builds](crate::jq::walk::yq_only_reads_and_builds) and whose
/// computed keys [go straight to the output](crate::jq::walk::yq_computed_keys_reach_output), and
/// no other: yq's key is still a null, which anything else can tell from the string `~` held here.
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

/// Parse the whole of `parser`'s input as one program.
fn finish_program(mut parser: Parser<'_>) -> Result<Program, Vec<ParseError>> {
    let result = parser.parse_program().and_then(|mut program| {
        // Ensure we consumed all input
        parser.skip_ws();
        if parser.is_eof() {
            if parser.mode == ParserMode::Yq {
                program.expr = yq_split_whole_program(program.expr);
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
mod tests {
    /// What yq mode parses `.name` to: a plain [`Expr::Field`], or for a `*`/`?`
    /// pattern the index over its matching keys (#3374).
    fn yq_field(name: &str) -> Expr {
        if Expr::is_yq_key_pattern(name) {
            Expr::index_by(Expr::Identity, Expr::yq_wildcard_keys(name))
        } else {
            Expr::Field(name.into())
        }
    }
    use super::*;

    /// #8438: a computed-bound slice followed by more stages parses to the flat pipe its spelled-out
    /// form does ([`push_pipe_stage`]). With no stage after it, the chain stays as it was built.
    #[test]
    fn a_computed_bound_slice_is_spliced_into_its_pipe_8438() {
        let yq = |src: &str| parse_with_mode(src, ParserMode::Yq).expect(src);
        for (chained, flat) in [
            (
                ".k as $i | .a[$i:] | length",
                ".k as $i | .a | .[$i:] | length",
            ),
            (
                ".a[(1 + 0 * length):] | length",
                ".a | .[(1 + 0 * length):] | length",
            ),
            (".a[.k:]? | length", ".a | .[.k:]? | length"),
            (
                ".a[:(length - 1)].c | length",
                ".a | .[:(length - 1)] | .c | length",
            ),
            (
                ".k as $i | length | .a[$i:]",
                ".k as $i | length | .a | .[$i:]",
            ),
            (
                ".k as $i | .a[$i:][.j:] | length",
                ".k as $i | .a | .[$i:] | .[.j:] | length",
            ),
        ] {
            assert_eq!(yq(chained), yq(flat), "{chained}");
        }
        // Alone, and in jq mode, nothing is spliced.
        assert!(matches!(yq(".a[.k:]"), Expr::Pipe(stages) if stages.len() == 2));
        let jq = parse_with_mode(".a[.k:] | length", ParserMode::Jq).expect("jq");
        assert!(matches!(&jq, Expr::Pipe(stages) if stages.len() == 2
            && matches!(&stages[0], Expr::SliceExpr { target, .. } if **target == Expr::Field("a".into()))));
    }

    /// #8100: [`is_yq_map_over_the_list`] reads back exactly the shape the list-walk rewrite of a
    /// `map` builds, and no plain `map`.
    #[test]
    fn a_map_over_the_list_is_read_back_8100() {
        let read_back = |src: &str| {
            let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
            let Expr::Pipe(stages) = expr else {
                return false;
            };
            stages
                .windows(2)
                .any(|pair| is_yq_map_over_the_list(&pair[0], &pair[1]))
        };
        for src in [
            "map(1, 2)",
            "map(env(X))",
            "map({})",
            "map(select(. > 1) | \"x\")",
            "map(select(. > 1) | (strenv(X) + \"a\"))",
        ] {
            assert!(read_back(src), "{src}");
        }
        for src in [
            "map(.)",
            "map(. + 1)",
            "map(select(. > 1))",
            "[.[] | (1, 2)] | map(.)",
        ] {
            assert!(!read_back(src), "{src}");
        }
        // The `if` alone, or one whose condition or branches differ, is not it.
        let rewritten = parse_with_mode("map(1, 2)", ParserMode::Yq).unwrap();
        let Expr::Pipe(stages) = rewritten else {
            panic!("a pipe");
        };
        let (head, last) = (&stages[0], &stages[1]);
        assert!(!is_yq_map_over_the_list(head, head));
        assert!(!is_yq_map_over_the_list(last, last));
        let Expr::If {
            cond, then_branch, ..
        } = head.clone()
        else {
            panic!("an if");
        };
        let other_else = Expr::If {
            cond: cond.clone(),
            then_branch: then_branch.clone(),
            else_branch: Box::new(Expr::Literal(Literal::Null)),
        };
        assert!(!is_yq_map_over_the_list(&other_else, last));
        let other_then = Expr::If {
            cond: cond.clone(),
            then_branch: Box::new(Expr::Identity),
            else_branch: Box::new(Expr::Identity),
        };
        assert!(!is_yq_map_over_the_list(&other_then, last));
        let other_cond = Expr::If {
            cond: Box::new(Expr::Literal(Literal::Bool(true))),
            then_branch,
            else_branch: Box::new(Expr::Identity),
        };
        assert!(!is_yq_map_over_the_list(&other_cond, last));
        let other_map = Expr::Builtin(Builtin::Map(Box::new(Expr::Literal(Literal::Null))));
        assert!(!is_yq_map_over_the_list(head, &other_map));
    }

    /// #8491: explicit pipes and `map(...)` in yq mode bind a computed index key to the fan-out's
    /// first node, keep single-output prefixes and static/no-input keys untouched (zero overhead),
    /// stop at per-candidate operators (`=`, `select`, `+`), skip the rewrite under
    /// [`enter_yq_main_key_reading_scope`], and leave jq mode untouched.
    #[test]
    fn yq_explicit_pipe_and_map_computed_keys_8491() {
        let has_key_ctx = |expr: &Expr| {
            any_subexpr(
                expr,
                &mut |e| matches!(e, Expr::As { var, .. } if var.starts_with(YQ_KEY_CONTEXT_PREFIX)),
            )
        };
        let is_list_map = |src: &str| {
            let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
            let Expr::Pipe(stages) = expr else {
                return false;
            };
            stages
                .windows(2)
                .any(|pair| is_yq_map_over_the_list(&pair[0], &pair[1]))
        };

        // Fan-out pipes and `map(...)` with a list-receiving computed key get a `%key context` bind.
        for src in [
            ".l[] | .a[.i]",
            ".l[] | . | .a[.i]",
            ".l[] | .a[.i] |= . + 10",
            ".l[] | del(.a[.i])",
            "(.l[] | .a[.i]) = 9",
            ".[] | .l[].a[.i]",
            "(.x, .y) | .l[].a[.i]",
            ".l | map(.a[.i])",
            ".l | map(.a[.i] |= . + 10)",
            ".l | map(del(.a[.i]))",
            "map(.l[].a[.i])",
            ".l[] | .a[.i] style = \"single\"",
            ".l | map(.a[.i] style = \"single\")",
            ".l[] | (.a[.i] | key) |= \"z\"",
            ".l | map((.a[.i] | key) |= \"z\")",
            "(.l[] | .a[.i] | key) = \"z\"",
            ".l[] | .x* | .a[.i]",
            ".* | .a[.i]",
            ".[] | (.l[].a[.i] | select(tag == \"!!map\") | .b[.j])",
            "map(.l[].a[.i] | select(tag == \"!!map\") | .b[.j])",
        ] {
            let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
            assert!(
                has_key_ctx(&expr),
                "expected first-node key binding for {src}"
            );
        }

        // `map` with a list-receiving computed key uses the `is_yq_map_over_the_list` shape so the
        // CLI preserves the mapped collection's style.
        for src in [
            "map(.a[.i])",
            "map(.a[.i] |= . + 10)",
            "map(del(.a[.i]))",
            "map(.l[].a[.i])",
            "map(.a[.i] style = \"single\")",
            "map((.a[.i] | key) |= \"z\")",
        ] {
            assert!(is_list_map(src), "expected list-map rewrite for {src}");
        }

        // Single-output left sides, static/no-input keys, wildcard field steps, wrapped
        // once-stages, and per-candidate operators stay untouched with zero overhead.
        for src in [
            ".x | .a[.i]",
            ".l[] | .a[0]",
            ".l[] | .a[$k]",
            ".l[] | .a[.i] = 9",
            ".l[] | (.a[.i] | key) = \"z\"",
            ".l[] | (.a[.i] + 10)",
            ".l[] | select(.a[.i] == 2)",
            ".l[] | .x*",
            ".l[] | del(.x*)",
            ".l[] | .x* |= . + 1",
            ".l | map(.x*)",
            ".l | map(.a[0])",
            ".l | map(.a[$k])",
            ".l | map(.a[.i] = 9)",
            ".l | map((.a[.i] | key) = \"z\")",
            ".l | map(.a[.i] + 10)",
            ".l | map(select(.a[.i] == 2))",
            ".l[] | (. | $v) | .a[.i]",
            ".l[] | with_dtf(\"2006\"; . | $v) | .a[.i]",
            ".l[] | (. | env(V)) | .a[.i]",
            ".l[] | with_dtf(\"2006\"; . | env(V)) | .a[.i]",
            ".l[1:] | .[] | select(key == 1) | .[key]",
            ".l[1:] | .[] | select(key == 1) | .[(path | length) - 1]",
            ".l[1:] | .[] | select(key == 1) | .[(parent | length) - 1]",
            ".l | map(.[key])",
        ] {
            let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
            assert!(
                !has_key_ctx(&expr),
                "unexpected first-node key binding for {src}"
            );
        }

        // Dotless bracket sentinels (`[1][0]`, `(1)[0]`, #8053) survive fan-out pipes and `map`.
        for src in [
            "[(1,2) | select(false) | [1][0]]",
            ".b | map(select(key == \"zz\") | (1)[0] | 3)",
            ".l[] | ((1)[0], .a[.i])",
        ] {
            let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
            assert!(
                any_subexpr(&expr, &mut |e| e.yq_dotless_bracket().is_some()),
                "expected dotless bracket sentinel preserved for {src}"
            );
        }

        // Outer fan-out hoists all inner `%key context` bindings out of `stages[0]` so no
        // `%key context` binding remains trapped inside a `FirstExpr`.
        for src in [
            ".[] | (.l[].a[.i] | select(tag == \"!!map\") | .b[.j])",
            "map(.l[].a[.i] | select(tag == \"!!map\") | .b[.j])",
        ] {
            let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
            let trapped = any_subexpr(
                &expr,
                &mut |e| matches!(e, Expr::FirstExpr(inner) if has_key_ctx(inner)),
            );
            assert!(
                !trapped,
                "expected no %key context binding trapped inside FirstExpr for {src}"
            );
        }

        // Under multi-document `--eval-all` (`enter_yq_main_key_reading_scope`), the rewrite is
        // skipped (#8497).
        {
            let _scope = enter_yq_main_key_reading_scope(true);
            for src in [
                ".l[] | .a[.i]",
                ".[] | .l[].a[.i]",
                ".l | map(.a[.i])",
                ".l[] | del(.a[.i])",
            ] {
                let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
                assert!(
                    !has_key_ctx(&expr),
                    "main key reading scope must skip binding for {src}"
                );
            }
        }

        // jq mode is 100% untouched.
        for src in [
            ".l[] | .a[.i]",
            ".[] | .l[].a[.i]",
            ".l | map(.a[.i])",
            ".l[] | .a[.i] |= . + 10",
            ".l[] | del(.a[.i])",
        ] {
            let expr = parse_with_mode(src, ParserMode::Jq).expect(src);
            assert!(!has_key_ctx(&expr), "jq mode must not bind {src}");
        }
    }

    /// #8028: the cut a `with_dtf` body takes at its once-stage. The predicate every pipe asks
    /// (`yq_once_wrapper_splits`) and the cut itself (`yq_once_wrapper_split`) must agree, or the
    /// rewrite finds a stage it then cannot cut; and each half is what the doc says. Parsed in jq
    /// mode, which has no once-stage rewrite of its own, so the body is as written.
    #[test]
    fn a_with_dtf_body_is_cut_at_its_once_stage_8028() {
        let jq = |src: &str| parse_with_mode(src, ParserMode::Jq).expect(src);
        let dtf = |layout: &str, body: Expr| {
            Expr::Builtin(Builtin::WithDtf(
                Box::new(Expr::Literal(Literal::String(layout.into()))),
                Box::new(body),
            ))
        };
        let l = |body: &str| dtf("L", jq(body));
        for (stage, halves) in [
            (l("now"), None),
            (l("now | tostring"), None),
            (l("."), None),
            (l("[now]"), None),
            (l("now, now"), None),
            // A layout that reads the node keeps the call per node.
            (
                Expr::Builtin(Builtin::WithDtf(
                    Box::new(jq(".fmt")),
                    Box::new(jq("test(\"A\") | now")),
                )),
                None,
            ),
            (l("test(\"A\") | now"), Some((l("test(\"A\")"), l("now")))),
            (
                l("ascii_downcase | (strenv(X) | tostring) | length"),
                Some((l("ascii_downcase"), l("strenv(X) | tostring | length"))),
            ),
            (
                dtf(
                    "L",
                    Expr::pipe(vec![dtf("M", jq("keys | now")), jq("tostring")]),
                ),
                Some((
                    dtf("L", dtf("M", jq("keys"))),
                    dtf("L", Expr::pipe(vec![dtf("M", jq("now")), jq("tostring")])),
                )),
            ),
        ] {
            let split = yq_once_wrapper_split(&stage, false);
            assert_eq!(
                yq_once_wrapper_splits(&stage, false),
                split.is_some(),
                "{stage:?}"
            );
            assert_eq!(split, halves, "{stage:?}");
        }
    }

    /// #7716: the recovery from a malformed object entry runs only after a syntax error: a program
    /// that parses never reaches it, so it leaves its lexer unbuilt and bison's quiet stretch unset.
    #[test]
    fn a_program_that_parses_never_reaches_the_entry_recovery_7716() {
        for source in [
            "{a: 1, \"b\": [1, {c: 2}], (\"d\"): {e: .x | .y}, $__loc__, @base64 \"f\": 3,}",
            ". as {a: $x, \"b\": [$y, {c: $z}], $w, (\"k\"): $v} | [$x, $y, $z, $w, $v]",
            "{a: {b: {c: (1 + 2)}}} | {x: \"\\(.a): \\({k: 1})\"}",
        ] {
            let mut parser = Parser::new(source);
            let result = parser.parse_program();
            assert!(result.is_ok(), "{source}: {result:?}");
            assert!(parser.recovery_lexer.is_none(), "{source}");
            assert_eq!(parser.recovery_quiet_until, 0, "{source}");
            assert!(parser.deferred_key_errors.is_empty(), "{source}");
        }
        // A malformed one does.
        let mut parser = Parser::new("{1+2: 3}");
        let result = parser.parse_program();
        assert!(result.is_ok());
        assert!(parser.recovery_lexer.is_some());
        assert_eq!(parser.deferred_key_errors.len(), 2);
    }

    /// #6854: yq's `|=` body that is a comma starting with a write applies each write in place;
    /// jq's `|=` takes the first output of its body, so jq mode keeps the comma as written.
    #[test]
    fn a_comma_update_body_is_rewritten_in_yq_mode_only_6854() {
        let source = ".a |= (.x = 7, .y = 1)";
        let jq = parse_with_mode(source, ParserMode::Jq).unwrap();
        let yq = parse_with_mode(source, ParserMode::Yq).unwrap();
        let comma_body = |expr: &Expr| match expr {
            Expr::Update { filter, .. } => {
                matches!(&**filter, Expr::Paren(inner) if matches!(&**inner, Expr::Comma(_)))
            }
            _ => false,
        };
        assert!(comma_body(&jq), "jq mode keeps the comma: {jq:?}");
        assert!(!comma_body(&yq), "yq mode applies each write: {yq:?}");
        // A body that starts with a value keeps its comma in both modes.
        let value_first = parse_with_mode(".a |= (5, .x = 7)", ParserMode::Yq).unwrap();
        assert!(comma_body(&value_first), "{value_first:?}");
    }

    /// #5613, #5616: jq 1.7.1's lexer and yq v4.53.3's both skip only space, tab and newline
    /// between tokens; CR, form feed, vertical tab, NBSP, U+0085, U+2028 and U+3000 are refused
    /// wherever a token could follow. A CR inside a comment is part of the comment. (The two
    /// keyword lookaheads share the predicate with `skip_ws`, but a refusal there is also reached
    /// by `skip_ws`, so no row here isolates them.)
    #[test]
    fn program_whitespace_is_space_tab_newline_only_5613_5616() {
        for mode in [ParserMode::Jq, ParserMode::Yq] {
            for c in [
                '\r', '\x0c', '\x0b', '\u{a0}', '\u{2028}', '\u{85}', '\u{3000}',
            ] {
                for text in [
                    format!("1{c}+ 1"),
                    format!("{c}1"),
                    format!("1{c}"),
                    format!("[1,{c}2]"),
                    format!("[1] | add{c}"),
                    format!("[1] | add{c}(.)"),
                    format!("def f: 1;{c}f"),
                    format!("def f: 1; f{c}"),
                ] {
                    let spaced = text.replace(c, " ");
                    let parse = |t: &str| parse_with_mode_and_extensions(t, mode, true);
                    if mode == ParserMode::Jq {
                        assert!(parse(&spaced).is_ok(), "control {spaced:?}");
                    } else if parse(&spaced).is_err() {
                        continue;
                    }
                    assert!(parse(&text).is_err(), "{mode:?} mode accepted {text:?}");
                }
            }
            for text in ["1 +\t1", "1 +\n1", "1 # c\r\n+ 1", "# c\r\n1"] {
                assert!(
                    parse_with_mode(text, mode).is_ok(),
                    "{mode:?} mode rejected {text:?}"
                );
            }
        }
    }

    /// #5616: three of yq v4.53.3's token regexes absorb Go's `\s*` (space, tab, newline, form feed,
    /// CR): `:`, the six comparison operators and `comments=` / `comments|=`. yq mode accepts a CR
    /// or form feed next to those and nowhere else; jq mode accepts it nowhere.
    #[test]
    fn yq_mode_absorbs_go_space_at_the_colon_comparisons_and_comments_5616() {
        for c in ['\r', '\x0c'] {
            for text in [
                format!("{{\"a\":{c}1}}"),
                format!("{{\"a\" :{c}1,\"b\":{c}2}}"),
                format!(".a =={c}1"),
                format!(".a {c}== 1"),
                format!("1{c}!= 2"),
                format!("1 <{c}2"),
                format!("1 <={c}2"),
                format!("1{c}{c}> 0"),
                format!(".a comments{c}= \"x\""),
                format!(".a comments{c}|= \"x\""),
            ] {
                assert!(
                    parse_with_mode(&text, ParserMode::Yq).is_ok(),
                    "yq mode rejected {text:?}"
                );
                assert!(
                    parse_with_mode(&text, ParserMode::Jq).is_err(),
                    "jq mode accepted {text:?}"
                );
            }
            for text in [
                format!("{{\"a\"{c}:1}}"),
                format!("{{\"a\":1,{c}\"b\":2}}"),
                format!(".a ={c}1"),
                format!("1 +{c}1"),
                format!(".a head_comment{c}= \"x\""),
                format!(".a comments ={c}\"x\""),
            ] {
                assert!(
                    parse_with_mode(&text, ParserMode::Yq).is_err(),
                    "yq mode accepted {text:?}"
                );
            }
        }
    }

    /// #5629: in yq mode a chain of comparisons folds from the right (`a == b == c` is
    /// `a == (b == c)`), because yq's shunting-yard pops only a strictly higher precedence and all
    /// six operators share one. jq mode refuses a second operator.
    #[test]
    fn a_comparison_chain_folds_from_the_right_in_yq_mode_only_5629() {
        let Expr::Compare { op, left, right } =
            parse_with_mode("1 == 2 != 3", ParserMode::Yq).unwrap()
        else {
            panic!("not a comparison");
        };
        assert_eq!(op, CompareOp::Eq);
        assert!(matches!(*left, Expr::Literal(_)));
        let Expr::Compare { op, left, right } = *right else {
            panic!("the right side is not the rest of the chain");
        };
        assert_eq!(op, CompareOp::Ne);
        assert!(matches!(
            (*left, *right),
            (Expr::Literal(_), Expr::Literal(_))
        ));
        for text in ["1 == 2 != 3", "1 < 2 < 3", "1 + 1 == 2 == true"] {
            assert!(
                parse_with_mode(text, ParserMode::Jq).is_err(),
                "jq mode accepted {text:?}"
            );
        }
        let long = vec!["1"; 5_000].join(" == ");
        assert!(parse_with_mode(&long, ParserMode::Yq).is_err());
    }

    /// #5591: a reserved word is no `def` name, bare parameter or `import ... as` namespace, in
    /// jq mode, with jq's own lookahead list and the error at the word; a `$name`, `not` and
    /// `__loc__` are not reserved there; and yq mode, whose lexer is its own, keeps its answers.
    #[test]
    fn a_reserved_word_is_not_a_name_in_jq_mode_5591() {
        for word in JQ_RESERVED_WORDS {
            for (text, expecting, at) in [
                (format!("def {word}: 1; 2"), "IDENT", 4),
                (format!("def f({word}): 1; 2"), "IDENT or BINDING", 6),
                (format!("def f(a; {word}): 1; 2"), "IDENT or BINDING", 9),
                (format!("import \"m\" as {word}; 1"), "IDENT or BINDING", 14),
            ] {
                let error = parse_program(&text).unwrap_err();
                assert_eq!(
                    (error.message.as_str(), error.position),
                    (
                        format!("syntax error, unexpected {word}, expecting {expecting}").as_str(),
                        at
                    ),
                    "{text:?}"
                );
            }
        }
        for text in [
            "def not: 1; 2",
            "def __loc__: 1; 2",
            "def f($if): $if; f(1)",
            "2 as $then | $then",
            "import \"m\" as $if; 1",
            "def f(not; __loc__): 1; 2",
        ] {
            parse_program(text).unwrap_or_else(|e| panic!("{text:?}: {}", e.message));
        }
        // yq's lexer has its own words (`def` is behind `--jq-extensions` there at all), and mode
        // decides: nothing here changes what it accepts.
        for text in ["def if: 1; 2", "def f(then): 1; 2"] {
            assert!(
                parse_program_with_mode_and_extensions(text, ParserMode::Yq, true).is_ok(),
                "{text:?}"
            );
        }
    }

    /// #5351: a text of definitions alone and one with a main expression after them build the
    /// same tree, so `has_main_expr` is what tells a library that may be loaded from one that
    /// jq refuses.
    #[test]
    #[allow(clippy::literal_string_with_formatting_args)] // jq object literals read like format arguments
    fn program_records_whether_a_main_expression_follows_the_definitions_5351() {
        for (text, has_main) in [
            ("", false),
            ("   # a comment\n", false),
            ("def f: 1;", false),
            ("def f: 1; def g: f;", false),
            ("module {a:1}; import \"m\" as m; def f: 1;", false),
            (".", true),
            ("def f: 1; .", true),
            ("def f: 1; f", true),
            ("import \"m\" as m; 1", true),
        ] {
            let program = parse_program(text).unwrap();
            assert_eq!(program.has_main_expr, has_main, "{text:?}");
        }
        assert!(Program::from_expr(Expr::Identity).has_main_expr);
        assert!(!Program::default().has_main_expr);
    }

    /// #2648: `filename` is real yq's builtin and not jq's, so only yq mode
    /// parses it as one; jq mode leaves it an ordinary (undefined) call.
    #[test]
    fn filename_is_a_builtin_in_yq_mode_only_2648() {
        let yq = parse_with_mode("filename", ParserMode::Yq).unwrap();
        assert!(matches!(yq, Expr::Builtin(Builtin::Filename)), "{yq:?}");
        let jq = parse_with_mode("filename", ParserMode::Jq).unwrap();
        assert!(!matches!(jq, Expr::Builtin(Builtin::Filename)), "{jq:?}");
        // A longer name that merely starts with it is not the builtin.
        let longer = parse_with_mode("filenames", ParserMode::Yq).unwrap();
        assert!(
            !matches!(longer, Expr::Builtin(Builtin::Filename)),
            "{longer:?}"
        );
    }

    /// #2126: a `del()` argument in yq mode keeps a string bracket key (`.["k"]`, `.[("k")]`) as the
    /// computed key it is, where it folds into the `.k` field step everywhere else; jq mode, and an
    /// integer key, always fold.
    #[test]
    fn a_string_bracket_key_stays_computed_only_in_a_yq_del_argument_2126() {
        let has_bracket =
            |expr: &Expr| any_subexpr(expr, &mut |e| matches!(e, Expr::IndexExpr { .. }));
        for src in [r#".["k"]"#, r#".[("k")]"#, r#".a["k"]"#] {
            let del = format!("del({src})");
            let yq = parse_with_mode(&del, ParserMode::Yq).unwrap();
            assert!(has_bracket(&yq), "{del}: {yq:?}");
            let jq = parse_with_mode(&del, ParserMode::Jq).unwrap();
            assert!(!has_bracket(&jq), "{del}: {jq:?}");
            // Outside `del()` the two spellings are one AST, as before.
            let read = parse_with_mode(src, ParserMode::Yq).unwrap();
            assert!(!has_bracket(&read), "{src}: {read:?}");
        }
        // The flag ends with the argument.
        let after = parse_with_mode(r#"del(.a) | .["k"]"#, ParserMode::Yq).unwrap();
        assert!(!has_bracket(&after), "{after:?}");
        // An integer key keeps folding to a static index inside `del()` too.
        let yq = parse_with_mode("del(.[0])", ParserMode::Yq).unwrap();
        assert!(!has_bracket(&yq), "{yq:?}");
        assert_eq!(
            parse_with_mode(".k", ParserMode::Yq).unwrap(),
            Expr::Field("k".into())
        );
    }

    #[test]
    fn test_identity() {
        assert_eq!(parse(".").unwrap(), Expr::Identity);
        assert_eq!(parse(" . ").unwrap(), Expr::Identity);
    }

    #[test]
    fn test_field_access() {
        assert_eq!(parse(".foo").unwrap(), Expr::Field("foo".into()));
        assert_eq!(parse(".foo_bar").unwrap(), Expr::Field("foo_bar".into()));
        assert_eq!(parse(".foo123").unwrap(), Expr::Field("foo123".into()));
        assert_eq!(parse("._private").unwrap(), Expr::Field("_private".into()));
    }

    #[test]
    fn test_index() {
        assert_eq!(parse(".[0]").unwrap(), Expr::index(0));
        assert_eq!(parse(".[42]").unwrap(), Expr::index(42));
        assert_eq!(parse(".[-1]").unwrap(), Expr::index(-1));
        assert_eq!(parse(".[ 0 ]").unwrap(), Expr::index(0));
    }

    #[test]
    fn test_iterate() {
        assert_eq!(parse(".[]").unwrap(), Expr::Iterate);
        assert_eq!(parse(".[ ]").unwrap(), Expr::Iterate);
    }

    #[test]
    fn test_slice() {
        assert_eq!(parse(".[1:3]").unwrap(), Expr::slice(Some(1), Some(3)));
        assert_eq!(parse(".[1:]").unwrap(), Expr::slice(Some(1), None));
        assert_eq!(parse(".[:3]").unwrap(), Expr::slice(None, Some(3)));
        // `[:]` is a syntax error in jq mode (#4407) and a full slice in yq mode (it returns the
        // whole array), not an iterate
        assert!(parse(".[:]").is_err());
        assert!(parse(".[ : ]").is_err());
        assert!(parse(".a[:]?").is_err());
        assert_eq!(
            parse_with_mode(".[:]", ParserMode::Yq).unwrap(),
            Expr::slice(None, None)
        );
    }

    #[test]
    fn test_optional() {
        assert_eq!(
            parse(".foo?").unwrap(),
            Expr::Optional(Box::new(Expr::Field("foo".into())))
        );
    }

    /// jq accepts postfix `?` after any Term, not just a path expression
    /// (#367). These cover the forms that used to fail with "unexpected
    /// character '?'" because only the dot-field and index-bracket
    /// productions checked for a trailing `?`.
    #[test]
    fn test_optional_after_builtin() {
        assert_eq!(
            parse("length?").unwrap(),
            Expr::Optional(Box::new(Expr::Builtin(Builtin::Length)))
        );
        assert_eq!(
            parse("keys?").unwrap(),
            Expr::Optional(Box::new(Expr::Builtin(Builtin::Keys)))
        );
        assert_eq!(
            parse("tonumber?").unwrap(),
            Expr::Optional(Box::new(Expr::Builtin(Builtin::ToNumber)))
        );
    }

    #[test]
    fn test_optional_after_parenthesized_expr() {
        assert_eq!(
            parse("(.a)?").unwrap(),
            Expr::Optional(Box::new(Expr::Paren(Box::new(Expr::Field("a".into())))))
        );
        assert_eq!(
            parse("(1)?").unwrap(),
            Expr::Optional(Box::new(Expr::Paren(Box::new(Expr::Literal(
                Literal::number_literal("1".to_string())
            )))))
        );
    }

    /// #7558: `split`/`splits`' flags and `combinations`' count are collected and checked
    /// ahead of the call when they hold a `?//`, and left in their slot otherwise, where several
    /// values still land in one array (`split(","; ("g", null))` is one split).
    #[test]
    fn test_collected_arg_with_an_alternative_bind_is_settled_first_7558() {
        for (program, splits) in [
            (r#"split(","; [1] as $q ?// $b | "g")"#, false),
            (r#"splits(","; [1] as $q ?// $b | "g")"#, true),
        ] {
            let Expr::As { var, body, .. } = parse(program).unwrap() else {
                panic!("{program}: expected `$re` bound first");
            };
            assert_eq!(var, COLLECTED_RE_VAR);
            let Expr::As { expr, var, body } = *body else {
                panic!("{program}: expected the flags collected");
            };
            assert_eq!(var, COLLECTED_VALUES_VAR);
            assert!(matches!(*expr, Expr::Array(_)), "{program}: {expr:?}");
            match (*body, splits) {
                (Expr::Builtin(Builtin::SplitsFlags(re, _)), true)
                | (Expr::Builtin(Builtin::SplitRegex(re, _)), false) => {
                    assert!(matches!(*re, Expr::Var(name) if name == COLLECTED_RE_VAR));
                }
                (other, _) => panic!("{program}: {other:?}"),
            }
        }
        let Expr::As { var, body, .. } = parse(r"combinations([1] as $q ?// $b | 2)").unwrap()
        else {
            panic!("expected the count collected");
        };
        assert_eq!(var, COLLECTED_VALUES_VAR);
        assert!(matches!(*body, Expr::Builtin(Builtin::CombinationsN(_))));
        // `in(xs)` is its definition, `. as $x | xs | has($x)`, so the input is bound first.
        let Expr::As { expr, var, body } = parse(r"in([1] as $q ?// $b | {})").unwrap() else {
            panic!("expected `in`'s input bound first");
        };
        assert_eq!(var, IN_INPUT_VAR);
        assert!(matches!(*expr, Expr::Identity));
        assert!(matches!(*body, Expr::Pipe(_)), "{body:?}");
        assert!(matches!(
            parse(r#"in({"a": 1})"#).unwrap(),
            Expr::Builtin(Builtin::In(_))
        ));
        // No `?//`: untouched, several values and all.
        assert!(matches!(
            parse(r#"split(","; ("g", null))"#).unwrap(),
            Expr::Builtin(Builtin::SplitRegex(..))
        ));
        assert!(matches!(
            parse("combinations(1, 2)").unwrap(),
            Expr::Builtin(Builtin::CombinationsN(_))
        ));
    }

    /// #3487: a builtin whose argument holds a `?//` bind is parsed as `K as $v | B($v)`, so
    /// the evaluators drive the argument through the `as` machinery; one without, and a
    /// closure parameter, are left as written.
    #[test]
    fn test_builtin_value_arg_with_an_alternative_bind_is_bound_first_3487() {
        let bound = parse(r#""ab" | startswith([1] as $q ?// $b | "a")"#).unwrap();
        let Expr::Pipe(stages) = bound else {
            panic!("expected a pipe, got {bound:?}");
        };
        let Expr::As { expr, var, body } = &stages[1] else {
            panic!("expected Expr::As, got {:?}", stages[1]);
        };
        assert!(matches!(expr.as_ref(), Expr::AsPattern { patterns, .. } if patterns.len() == 2));
        assert_eq!(var, VALUE_ARG_VAR);
        assert!(matches!(
            body.as_ref(),
            Expr::Builtin(Builtin::Startswith(arg)) if matches!(arg.as_ref(), Expr::Var(name) if name == VALUE_ARG_VAR)
        ));

        // A shadowing definition is left to `wrap_shadowable_call`: the call stays a builtin
        // shape it can read back.
        let shadowed = parse(r#"def has(x): 1; has([1] as $q ?// $b | "a")"#).unwrap();
        assert!(
            format!("{shadowed:?}").contains("Builtin(Has("),
            "{shadowed:?}"
        );

        // No `?//` in the argument: untouched.
        assert!(matches!(
            parse(r#"startswith("a")"#).unwrap(),
            Expr::Builtin(Builtin::Startswith(_))
        ));
        // A closure parameter is not bound once per value: `map(f)` with a `?//` in `f` is jq's
        // own `def map(f): [.[] | f];`, `f` passed as the closure (#7602).
        assert!(matches!(
            parse("map([1] as $q ?// $b | $b)").unwrap(),
            Expr::FuncDef { name, then, .. } if name == MAP_DEF && matches!(
                then.as_ref(),
                Expr::FuncCall { args, .. } if matches!(args.as_slice(), [Expr::AsPattern { .. }])
            )
        ));
        assert!(matches!(
            parse("map([1] as $q | $q)").unwrap(),
            Expr::Builtin(Builtin::Map(_))
        ));
        // `error(msg)` is jq's `msg|error`.
        assert!(matches!(
            parse("error([1] as $q ?// $b | $b)").unwrap(),
            Expr::Pipe(stages) if matches!(stages.as_slice(), [_, Expr::Error(None)])
        ));
        assert!(matches!(
            parse(r#"error("x")"#).unwrap(),
            Expr::Error(Some(_))
        ));
        // `value_arg`/`with_value_arg` agree on which builtins have one.
        let has = Builtin::Has(Box::new(Expr::Identity));
        assert!(matches!(has.value_arg(), Some(Expr::Identity)));
        assert!(matches!(
            has.with_value_arg(Expr::Var("x".to_string())),
            Some(Builtin::Has(arg)) if matches!(*arg, Expr::Var(_))
        ));
        assert!(Builtin::Map(Box::new(Expr::Identity)).value_arg().is_none());
        assert!(Builtin::Type.with_value_arg(Expr::Identity).is_none());
    }

    /// #7474: a value argument that can yield more than one value is bound first, in jq's
    /// nesting order, from the outermost argument down to the innermost one that needs it; a
    /// call whose arguments each yield one value (an array or object construction included)
    /// keeps its builtin shape, and yq mode never binds a generator.
    #[test]
    fn test_builtin_generator_value_args_are_bound_in_jq_order_7474() {
        // One argument.
        let bound = parse("ltrimstr(.[])").unwrap();
        assert!(
            matches!(&bound, Expr::As { var, body, .. } if var == VALUE_ARG_VAR
                && matches!(body.as_ref(), Expr::Builtin(Builtin::Ltrimstr(_)))),
            "{bound:?}"
        );
        // `setpath(p; v)` nests `v` outermost; a generator `p` binds `v` too, so `v` is still
        // evaluated first.
        let Expr::As {
            expr: outer,
            var: outer_var,
            body,
        } = parse("setpath(.[]; 1)").unwrap()
        else {
            panic!("expected an outer binding");
        };
        assert_eq!(
            (outer.as_ref(), outer_var.as_str()),
            (
                &Expr::Literal(Literal::number_literal("1".to_string())),
                VALUE_ARG_VARS[0]
            )
        );
        assert!(
            matches!(body.as_ref(), Expr::As { expr, var, body }
                if matches!(expr.as_ref(), Expr::Iterate) && var == VALUE_ARG_VARS[1]
                && matches!(body.as_ref(), Expr::Builtin(Builtin::SetPath(p, v))
                    if matches!(p.as_ref(), Expr::Var(n) if n == VALUE_ARG_VARS[1])
                    && matches!(v.as_ref(), Expr::Var(n) if n == VALUE_ARG_VARS[0]))),
            "{body:?}"
        );
        // A generator `v` binds only `v`: `p` is inner and stays in place.
        assert!(matches!(
            parse("setpath([\"a\"]; .[])").unwrap(),
            Expr::As { body, .. } if matches!(body.as_ref(), Expr::Builtin(Builtin::SetPath(p, _))
                if matches!(p.as_ref(), Expr::Array(_)))
        ));
        // `sub`'s replacement is a closure: a generator there is not bound.
        assert!(matches!(
            parse(r#"sub("a"; ("X", "Y"))"#).unwrap(),
            Expr::Builtin(Builtin::Sub(..))
        ));
        // Single-valued arguments, constructions included, keep the builtin shape.
        for program in [
            r#"getpath(["a", "b"])"#,
            r#"contains({"a": [1, 2]})"#,
            r#"test("a"; "i")"#,
            "has($k)",
            "pow(.a; 2)",
        ] {
            let parsed = parse(program).unwrap();
            assert!(matches!(parsed, Expr::Builtin(_)), "{program}: {parsed:?}");
        }
        // yq mode keeps the call as written.
        let yq = parse_with_mode(r#"has(("a", "b"))"#, ParserMode::Yq).unwrap();
        assert!(format!("{yq:?}").contains("Builtin(Has("), "{yq:?}");
        assert!(!format!("{yq:?}").contains("As {"), "{yq:?}");
    }

    #[test]
    fn test_optional_after_function_call() {
        match parse("first(.[])?").unwrap() {
            Expr::Optional(inner) => assert!(matches!(*inner, Expr::FirstExpr(_))),
            other => panic!("expected Expr::Optional, got {other:?}"),
        }
        match parse(r#"getpath(["a"])?"#).unwrap() {
            Expr::Optional(inner) => {
                assert!(matches!(*inner, Expr::Builtin(Builtin::GetPath(_))));
            }
            other => panic!("expected Expr::Optional, got {other:?}"),
        }
        match parse(r#"setpath(["a"];1)?"#).unwrap() {
            Expr::Optional(inner) => {
                assert!(matches!(*inner, Expr::Builtin(Builtin::SetPath(_, _))));
            }
            other => panic!("expected Expr::Optional, got {other:?}"),
        }
    }

    #[test]
    fn test_optional_after_variable_and_identity() {
        assert_eq!(
            parse("$x?").unwrap(),
            Expr::Optional(Box::new(Expr::Var("x".into())))
        );
        assert_eq!(
            parse(".?").unwrap(),
            Expr::Optional(Box::new(Expr::Identity))
        );
    }

    #[test]
    fn test_chained() {
        assert_eq!(
            parse(".foo.bar").unwrap(),
            Expr::Pipe(vec![Expr::Field("foo".into()), Expr::Field("bar".into()),].into())
        );

        assert_eq!(
            parse(".foo[0]").unwrap(),
            Expr::Pipe(vec![Expr::Field("foo".into()), Expr::index(0),].into())
        );

        assert_eq!(
            parse(".foo.bar[0].baz").unwrap(),
            Expr::Pipe(
                vec![
                    Expr::Field("foo".into()),
                    Expr::Field("bar".into()),
                    Expr::index(0),
                    Expr::Field("baz".into()),
                ]
                .into()
            )
        );

        assert_eq!(
            parse(".users[].name").unwrap(),
            Expr::Pipe(
                vec![
                    Expr::Field("users".into()),
                    Expr::Iterate,
                    Expr::Field("name".into()),
                ]
                .into()
            )
        );
    }

    #[test]
    fn test_comma() {
        assert_eq!(
            parse(".foo, .bar").unwrap(),
            Expr::Comma(vec![Expr::Field("foo".into()), Expr::Field("bar".into()),])
        );

        assert_eq!(
            parse(".a, .b, .c").unwrap(),
            Expr::Comma(vec![
                Expr::Field("a".into()),
                Expr::Field("b".into()),
                Expr::Field("c".into()),
            ])
        );
    }

    /// `|` is the loosest operator and `,` binds tighter, so a pipe stage is a
    /// comma list — not the other way round (#462).
    ///
    /// These assert the AST *shape*, because the failure this pins was silent
    /// at the value level: `1,2,3 | . * 2` still produced three outputs, just
    /// with the first two untransformed.
    #[test]
    fn test_comma_binds_tighter_than_pipe() {
        let int = |i: i64| Expr::Literal(Literal::number_literal(i.to_string()));

        // (1,2) | 3 — not 1, (2 | 3)
        assert_eq!(
            parse("1,2 | 3").unwrap(),
            Expr::Pipe(vec![Expr::Comma(vec![int(1), int(2)]), int(3)].into())
        );

        // Every stage is a comma list, so both sides group.
        assert_eq!(
            parse("1,2 | 3,4").unwrap(),
            Expr::Pipe(
                vec![
                    Expr::Comma(vec![int(1), int(2)]),
                    Expr::Comma(vec![int(3), int(4)]),
                ]
                .into()
            )
        );

        // A pipe of three stages stays flat, with only the comma stage nested.
        assert_eq!(
            parse(".a | 1,2 | .b").unwrap(),
            Expr::Pipe(
                vec![
                    Expr::Field("a".into()),
                    Expr::Comma(vec![int(1), int(2)]),
                    Expr::Field("b".into()),
                ]
                .into()
            )
        );

        // Explicit parens were the old workaround; they must still mean the
        // same thing they always did.
        assert_eq!(
            parse("(1,2) | 3").unwrap(),
            Expr::Pipe(
                vec![
                    Expr::Paren(Box::new(Expr::Comma(vec![int(1), int(2)]))),
                    int(3),
                ]
                .into()
            )
        );

        // A comma with no pipe is still a bare comma — no spurious Pipe wrapper.
        assert_eq!(parse("1,2").unwrap(), Expr::Comma(vec![int(1), int(2)]));
    }

    /// The mirror image of the test above, for yq mode (#2420).
    ///
    /// Real yq's precedence table (`pkg/yqlib/operation.go`, v4.53.3) gives
    /// `pipeOpType` **30** and `unionOpType` (`,`) **10**, so `A, B | C` is
    /// `A, (B | C)` there — the opposite of jq's `parser.y`. ADR-0018 rule 2
    /// says the *mode* decides, so the load-bearing assertion here is that the
    /// **same source text parses to two different ASTs** depending on
    /// `ParserMode`, not that either shape exists in isolation.
    /// #2451 rule 2: in yq mode a union whose *innermost* pair is two
    /// identity-transparent operands drops the second one at parse time.
    ///
    /// Real yq's `,` appends its right operand only when the two operands
    /// return different backing lists (`operator_union.go:32`, v4.53.3), and
    /// `.` returns its input context object verbatim. Chained `,` is
    /// right-associative there, so only the innermost pair can ever collapse
    /// -- which, over this parser's flat operand list, is one `pop`.
    ///
    /// The survivor stays wrapped in a one-branch `Expr::Comma`, because a
    /// union always builds a fresh list and so an *enclosing* union must
    /// still append it: `(.a, .b) | ((., .), .)` prints 4 lines in real yq,
    /// which unwrapping to a bare `Expr::Identity` would turn into 2.
    ///
    /// jq mode never collapses -- `jq -c '(.a, .b) | (., .)'` prints four
    /// lines (captured from /usr/bin/jq 1.7.1).
    #[test]
    fn test_yq_union_of_two_identities_yields_the_list_once_2451() {
        let yq = |s: &str| parse_with_mode(s, ParserMode::Yq).unwrap();
        let id = Expr::Identity;

        // The innermost pair collapses; the survivor keeps its union wrapper.
        assert_eq!(yq("., ."), Expr::Comma(vec![id.clone()]));
        assert_eq!(yq("., ., ."), Expr::Comma(vec![id.clone(), id.clone()]));
        assert_eq!(
            yq("., ., ., ."),
            Expr::Comma(vec![id.clone(), id.clone(), id.clone()])
        );

        // Transparent through parens and through a pipe of identities --
        // `pipeOperator` reuses its left side's list rather than copying it.
        assert_eq!(
            yq("(.), ."),
            Expr::Comma(vec![Expr::Paren(Box::new(id.clone()))])
        );
        assert_eq!(
            yq(". | ., ."),
            Expr::Comma(vec![Expr::Pipe(vec![id.clone(), id.clone()].into())])
        );

        // A non-transparent operand on either side of the innermost pair
        // blocks the collapse; every operand still contributes.
        assert_eq!(
            yq("., ., .c"),
            Expr::Comma(vec![id.clone(), id.clone(), Expr::Field("c".into())])
        );
        assert_eq!(
            yq(".c, ."),
            Expr::Comma(vec![Expr::Field("c".into()), id.clone()])
        );

        // A nested union is a fresh list, so the outer pair does not collapse
        // even though the inner one did.
        assert_eq!(
            yq("(., .), ."),
            Expr::Comma(vec![
                Expr::Paren(Box::new(Expr::Comma(vec![id.clone()]))),
                id.clone(),
            ])
        );

        // jq mode is untouched: `parse_comma_expr` has no collapse at all.
        assert_eq!(parse("., .").unwrap(), Expr::Comma(vec![id.clone(), id]));
    }

    /// #3397: in jq mode an `as` binds only the Term before it and its body
    /// runs to the end of the enclosing expression, so an operator before the
    /// Term takes the whole binding as its right operand; yq binds the whole
    /// left expression. Both spellings are pinned side by side so neither
    /// mode can drift onto the other's rule.
    #[test]
    fn test_as_binds_only_the_preceding_term_in_jq_mode_3397() {
        let int = |i: i64| Expr::Literal(Literal::number_literal(i.to_string()));
        let yq = |s: &str| parse_with_mode(s, ParserMode::Yq).unwrap();
        let is_as = |e: &Expr| matches!(e, Expr::As { .. });

        // `2 * 1 as $x | $x + 10` is `2 * (1 as $x | $x + 10)` in jq.
        let product = parse("2 * 1 as $x | $x + 10").unwrap();
        assert!(
            matches!(
                &product,
                Expr::Arithmetic { op: ArithOp::Mul(_), left, right, .. }
                    if **left == int(2) && is_as(right)
            ),
            "{product:?}"
        );
        // ... and `(2 * 1) as $x | $x + 10` in yq.
        assert!(is_as(&yq("2 * 1 as $x | $x + 10")));

        // Unary minus covers the whole binding: `-1 as $i | $i` is
        // `-(1 as $i | $i)` in jq, with `$i` bound to the *positive* literal.
        let negated = parse("-1 as $i | $i").unwrap();
        assert!(
            matches!(
                &negated,
                Expr::Negate(inner)
                    if matches!(&**inner, Expr::As { expr, .. } if **expr == int(1))
            ),
            "{negated:?}"
        );

        // jq's `'-' Exp` also covers the multiplicative chain after its
        // operand: `-.a * 2` is `-(.a * 2)`, and so is `-2 * 3`. yq has no
        // unary minus (#8048), only a negative number token: `-2 * 3` is
        // `(-2) * 3` there.
        assert!(matches!(
            parse("-.a * 2").unwrap(),
            Expr::Negate(inner) if matches!(*inner, Expr::Arithmetic { .. })
        ));
        assert!(matches!(
            parse("-2 * 3").unwrap(),
            Expr::Negate(inner) if matches!(*inner, Expr::Arithmetic { .. })
        ));
        assert!(matches!(yq("-2 * 3"), Expr::Arithmetic { .. }));
        assert_eq!(
            parse_with_mode("-.a * 2", ParserMode::Yq)
                .unwrap_err()
                .message,
            "'-' expects 2 args but there is 1"
        );
        // A plain negative literal still folds its sign, so `.[-1]` keeps
        // its static index fast path.
        assert_eq!(parse("-1").unwrap(), int(-1));
        assert!(matches!(parse(".[-1]").unwrap(), Expr::Index { .. }));

        // A `catch` handler scopes the binding inside it.
        assert!(matches!(
            parse("try 1 catch 0 as $v | $v").unwrap(),
            Expr::Try { catch: Some(handler), .. } if is_as(&handler)
        ));
    }

    /// #3397: what a binding's body cannot take is a second non-associative
    /// operator, which jq rejects. The operator ladder above the binding
    /// must not take the finished binding as *its* left operand.
    #[test]
    fn test_second_non_associative_operator_after_a_binding_is_rejected_3397() {
        for src in [
            "1 as $x | $x == 1 == 1",
            "1 as $x | $x < 2 > 1",
            "1 as $x | .a = 1 = 2",
            "1 as $x | .a += 1 |= 2",
            "1 as $x | .a //= 1 //= 2",
            "-1 as $x | $x == 1 == 1",
            "[1 as $x | $x <= 2 != 3]",
            "(1 + 2 as $x | $x < 3 < 4)",
        ] {
            assert!(parse(src).is_err(), "`{src}` must be a parse error");
        }
        // The parenthesised spellings, and one comparison per binding, parse.
        for src in [
            "1 as $x | ($x == 1) == true",
            "(1 as $x | $x == 1) == true",
            "1 as $x | $x == 1",
            "[1 as $x | $x == 1] == [true]",
        ] {
            assert!(parse(src).is_ok(), "`{src}` must parse");
        }
    }

    #[test]
    fn test_yq_mode_and_or_bind_looser_than_pipe_2506() {
        let int = |i: i64| Expr::Literal(Literal::number_literal(i.to_string()));
        let yq = |s: &str| parse_with_mode(s, ParserMode::Yq).unwrap();
        let f = |n: &str| Expr::Field(n.into());
        let and = |l: Expr, r: Expr| Expr::And(Box::new(l), Box::new(r));
        let or = |l: Expr, r: Expr| Expr::Or(Box::new(l), Box::new(r));

        // yq: `and`/`or` are precedence 20, `|` is 30 -- the pipe is consumed
        // into the *left* operand. jq ranks `|` loosest, so the pipe wins.
        assert_eq!(
            yq(".a | 1 and .b"),
            and(Expr::Pipe(vec![f("a"), int(1)].into()), f("b"))
        );
        assert_eq!(
            parse(".a | 1 and .b").unwrap(),
            Expr::Pipe(vec![f("a"), and(int(1), f("b"))].into())
        );

        // One precedence for both, popped only on strictly greater, so an
        // `and`/`or` chain nests to the right in yq and to the left in jq.
        assert_eq!(yq("1 and 2 or 3"), and(int(1), or(int(2), int(3))));
        assert_eq!(
            parse("1 and 2 or 3").unwrap(),
            or(and(int(1), int(2)), int(3))
        );
        assert_eq!(yq("1 and 2 and 3"), and(int(1), and(int(2), int(3))));
        assert_eq!(
            parse("1 and 2 and 3").unwrap(),
            and(and(int(1), int(2)), int(3))
        );

        // `,` (10) is still looser than `and`/`or` (20), in both modes, so a
        // comma operand is a whole boolean chain.
        assert_eq!(
            yq("1 and 2, 3"),
            Expr::Comma(vec![and(int(1), int(2)), int(3)])
        );

        // `//` (42) and `=` (40) outrank `and`/`or` in yq; in jq they are
        // looser than `or`, so the two modes bracket these the other way.
        assert_eq!(
            yq(".a // .b or 1"),
            or(
                Expr::Alternative(Box::new(f("a")), Box::new(f("b"))),
                int(1)
            )
        );
        assert_eq!(
            parse(".a // .b or 1").unwrap(),
            Expr::Alternative(Box::new(f("a")), Box::new(or(f("b"), int(1))))
        );

        // Parentheses are a boundary the shunting yard cannot see across, so
        // they restore jq's grouping -- which is what leaves `select(.x and
        // .y)`, `[...]` contents and object values parsing per operand.
        assert_eq!(
            yq(".a | (1 and .b)"),
            Expr::Pipe(vec![f("a"), Expr::Paren(Box::new(and(int(1), f("b")))),].into())
        );

        // An object value carries the level too (yq's `:` is precedence 15,
        // under `and`/`or`'s 20), and still stops at the entry-separating `,`.
        assert_eq!(
            yq(r#"{"k": .a | .b and .c}"#),
            Expr::Object(vec![ObjectEntry {
                key: ObjectKey::Literal("k".into()),
                value: and(Expr::Pipe(vec![f("a"), f("b")].into()), f("c")),
            }])
        );
    }

    #[test]
    fn test_yq_mode_pipe_binds_tighter_than_comma_2420() {
        let int = |i: i64| Expr::Literal(Literal::number_literal(i.to_string()));
        let yq = |s: &str| parse_with_mode(s, ParserMode::Yq).unwrap();

        // One text, two modes, two shapes.
        assert_eq!(
            parse("1,2 | 3").unwrap(),
            Expr::Pipe(vec![Expr::Comma(vec![int(1), int(2)]), int(3)].into())
        );
        assert_eq!(
            yq("1,2 | 3"),
            Expr::Comma(vec![int(1), Expr::Pipe(vec![int(2), int(3)].into())])
        );

        // The comma stays n-ary at the top and every operand is a whole pipe
        // chain, so `1,2 | 3,4` is three operands, not two comma stages.
        assert_eq!(
            yq("1,2 | 3,4"),
            Expr::Comma(vec![
                int(1),
                Expr::Pipe(vec![int(2), int(3)].into()),
                int(4)
            ])
        );

        // `.a | 1,2 | .b` is `(.a | 1), (2 | .b)` — two independent chains.
        assert_eq!(
            yq(".a | 1,2 | .b"),
            Expr::Comma(vec![
                Expr::Pipe(vec![Expr::Field("a".into()), int(1)].into()),
                Expr::Pipe(vec![int(2), Expr::Field("b".into())].into()),
            ])
        );

        // Parentheses are a boundary the shunting yard cannot see across, so
        // they restore jq's grouping in yq mode too.
        assert_eq!(
            yq("(1,2) | 3"),
            Expr::Pipe(
                vec![
                    Expr::Paren(Box::new(Expr::Comma(vec![int(1), int(2)]))),
                    int(3),
                ]
                .into()
            )
        );

        // Construction brackets are *not* such a boundary: they scope
        // evaluation, not precedence.
        assert_eq!(
            yq("[1,2 | 3]"),
            Expr::Array(Box::new(Expr::Comma(vec![
                int(1),
                Expr::Pipe(vec![int(2), int(3)].into()),
            ])))
        );
        assert_eq!(
            parse("[1,2 | 3]").unwrap(),
            Expr::Array(Box::new(Expr::Pipe(
                vec![Expr::Comma(vec![int(1), int(2)]), int(3),].into()
            )))
        );

        // Neither operator alone changes shape, in either mode.
        assert_eq!(yq("1,2"), Expr::Comma(vec![int(1), int(2)]));
        assert_eq!(yq("1 | 2"), Expr::Pipe(vec![int(1), int(2)].into()));
    }

    /// `as` binds below the comma: its body swallows the rest of the
    /// expression, so only the *last* comma operand is bound (#462).
    #[test]
    fn test_as_binds_inside_comma_operand() {
        let int = |i: i64| Expr::Literal(Literal::number_literal(i.to_string()));

        // 1, (2 as $x | $x) — not (1,2) as $x | $x
        assert_eq!(
            parse("1,2 as $x | $x").unwrap(),
            Expr::Comma(vec![
                int(1),
                Expr::As {
                    expr: Box::new(int(2)),
                    var: "x".into(),
                    body: Box::new(Expr::Var("x".into())),
                },
            ])
        );

        // The binding body is a full expression, comma included.
        assert_eq!(
            parse("1 as $x | 2,3").unwrap(),
            Expr::As {
                expr: Box::new(int(1)),
                var: "x".into(),
                body: Box::new(Expr::Comma(vec![int(2), int(3)])),
            }
        );
    }

    /// Object values are jq's `ExpD`, not `Exp`: the `,` inside `{...}`
    /// separates entries and must not be swallowed by a value (#462).
    #[test]
    fn test_object_value_stops_at_comma() {
        let entries = match parse("{a: 1, b: 2}").unwrap() {
            Expr::Object(entries) => entries,
            other => panic!("expected an object, got {other:?}"),
        };
        assert_eq!(entries.len(), 2, "the `,` must separate two entries");
        assert_eq!(
            entries[0].value,
            Expr::Literal(Literal::number_literal("1".to_string()))
        );
        assert_eq!(
            entries[1].value,
            Expr::Literal(Literal::number_literal("2".to_string()))
        );

        // Parens are how a value fans out, and they still work.
        let entries = match parse("{a: (1,2)}").unwrap() {
            Expr::Object(entries) => entries,
            other => panic!("expected an object, got {other:?}"),
        };
        assert_eq!(entries.len(), 1);
        assert!(matches!(entries[0].value, Expr::Paren(_)));

        // A pipe inside a value is still accepted, and still stops at the `,`.
        let entries = match parse("{a: .x | .y, b: 2}").unwrap() {
            Expr::Object(entries) => entries,
            other => panic!("expected an object, got {other:?}"),
        };
        assert_eq!(entries.len(), 2);
        assert!(matches!(entries[0].value, Expr::Pipe(_)));
    }

    /// #3105: an object-construction value is jq's `ExpD`, not `Exp` -- a
    /// `Term` (with unary negation and `|` chains) and *nothing else*. Every
    /// accepted/rejected row below is confirmed live against jq 1.7.1.
    #[test]
    fn test_object_value_is_expd_not_exp_3105() {
        // Rejected by real jq: a bare `Exp`-construct in value position.
        for value in [
            "if true then 1 else 2 end",
            "reduce (1,2) as $i (0;.+$i)",
            "foreach (1,2) as $i (0;.+$i;.)",
            "if true then 1 else 2 end | .",
            "reduce (1,2) as $i (0;.+$i) | .",
            "if true then 1 else 2 end | if true then 3 else 4 end",
            "try .",
            "try . catch .",
            "label $x | 1",
            "def f: 1; 2",
            "1 as $x | $x",
            "1+2",
            "1 - 2",
            "1 * 2",
            "1 / 2",
            "1 % 2",
            "1 == 2",
            "1 and 2",
            "1 or 2",
            "1 ?// 2",
            // A generic trailing `?` demotes any `Exp`, even a Term-shaped
            // call -- `.foo?` (the postfix form) is a Term and stays legal,
            // covered in the accepted set below.
            r#"error("x")?"#,
            "1?",
            "(1)?",
            // Unary minus over a non-Term propagates the rejection, and over
            // `try`/`label`/`def` -- which leave the flag true -- it must
            // still be caught by peeling the negation (jq 1.7.1: exit 3).
            "-if true then 1 else 2 end",
            "-try .",
            "-label $x | 1",
            "-def f: 1; f",
        ] {
            let filter = format!("{{a: {value}}}");
            assert!(
                parse(&filter).is_err(),
                "`{filter}` must be a parse error (jq 1.7.1 rejects it): {filter}"
            );
        }

        // Accepted by real jq: genuine Terms, pipe chains, and full `Exp`s
        // restored by parens/collection syntax.
        for value in [
            "(if true then 1 else 2 end)",
            "(reduce (1,2) as $i (0;.+$i))",
            "(1+2)",
            "(label $x | 1)",
            "1 | 2",
            "-1",
            "-.foo",
            ".",
            ".foo?",
            ".[0]?",
            "..",
            "1[0]",
            "[1,2]",
            "[if true then 1 else 2 end]",
            // `-(try .)` is parse-OK in jq (then runtime-fails): the whole
            // operand is one parenthesized `Term`, and negation of a
            // `Term` is legal (jq 1.7.1: exit 5, not parse error).
            "-(try .)",
            "- -1",
            "--1",
            "$x",
            "$x[]",
            "@base64",
            "foo(1)",
            "break $x",
        ] {
            let filter = format!("{{a: {value}}}");
            assert!(
                parse(&filter).is_ok(),
                "`{filter}` must parse (jq 1.7.1 accepts it)"
            );
        }
    }

    /// The bodies that jq spells as a full `Exp` accept a bare comma. Before
    /// #462 these were parsed one level too tight and rejected it outright.
    #[test]
    fn test_comma_accepted_in_exp_bodies() {
        assert!(parse("if true then 1,2 else 3 end").is_ok());
        assert!(parse("if true then 1 elif false then 2,3 else 4 end").is_ok());
        assert!(parse("if false then 1 else 2,3 end").is_ok());
        assert!(parse("def f: 1,2; f").is_ok());
        assert!(parse("label $out | 1,2").is_ok());
        assert!(parse("[1,2] as [$a,$b] | $a,$b").is_ok());
        assert!(parse(r#""\(1,2)""#).is_ok());
        assert!(parse("range(1,2; 4)").is_ok());
        assert!(parse("first(1,2)").is_ok());
        assert!(parse("last(1,2)").is_ok());
        assert!(parse("error(1,2)").is_ok());
        assert!(parse("repeat(1,2)").is_ok());
    }

    /// #3038: a bare (unparenthesized) `if`/`reduce`/`foreach` is not a
    /// `Term` in jq's grammar, so `as` cannot follow one directly -- jq
    /// 1.7.1 rejects every row here with a compile error, confirmed live.
    #[test]
    fn test_bare_if_reduce_foreach_before_as_is_rejected() {
        assert!(parse("reduce empty as $i (.; .) as $z | 1").is_err());
        assert!(parse("foreach (1) as $i (.; .) as $z | $z").is_err());
        assert!(parse("if true then . end as $z | $z").is_err());
        assert!(parse("if true then . else 2 end as $z | $z").is_err());
        // Still rejected embedded in a larger expression: the operand
        // immediately before `as` is still the bare `reduce`.
        assert!(parse("1 + reduce empty as $i (.; .) as $z | $z").is_err());

        // The parenthesized form is a genuine `Term` and stays legal, as
        // does every other operand shape that doesn't involve a bare
        // if/reduce/foreach at all.
        assert!(parse("(reduce empty as $i (.; .)) as $z | $z").is_ok());
        assert!(parse("(if true then . end) as $z | $z").is_ok());
        assert!(parse("try . as $z | $z").is_ok());
        assert!(parse("label $f | . as $z | $z").is_ok());
        assert!(parse("def f: .; f as $z | $z").is_ok());
        assert!(parse("1 + 2 as $z | $z").is_ok());

        // A bare if/reduce/foreach used *without* a trailing `as` is
        // unaffected -- this issue is scoped to the `as`-binding position.
        assert!(parse("if true then . end").is_ok());
        assert!(parse("reduce (1,2,3) as $i (0; .+$i)").is_ok());
        assert!(parse("foreach (1,2,3) as $i (0; .+$i; .)").is_ok());
        assert!(parse("[if true then 1 end]").is_ok());
        assert!(parse("[reduce (1,2) as $i (0;.+$i)] as $z | $z").is_ok());

        // A bare if/reduce/foreach at the head of one pipe stage does not
        // leak into a *later*, unrelated stage's own operand -- an earlier
        // draft of this fix left a stale flag from `reduce`'s own parse in
        // place across the `|`, wrongly rejecting the ordinary `.` after it
        // (confirmed live: both rows below are accepted by jq 1.7.1).
        assert!(parse("reduce empty as $i (.;.) | . as $z | $z").is_ok());
        assert!(parse("if true then 1 end | . as $z | $z").is_ok());

        // Any generic `EXPR?` suppression (not the dedicated `.foo?`/
        // `.[0]?` postfix-optional form, which stays a Term) is *also*
        // never a Term in jq's grammar, regardless of what it wraps --
        // confirmed live: even `error("x")?`, wrapping an otherwise
        // Term-shaped function call, is rejected before `as`.
        assert!(parse("1? as $z | $z").is_err());
        assert!(parse("(1)? as $z | $z").is_err());
        assert!(parse("empty? as $z | $z").is_err());
        assert!(parse("(if true then 1 end)? as $z | $z").is_err());
        assert!(parse(".a? as $z | $z").is_ok());

        // Unary minus and `try` each propagate their operand's own
        // term-status rather than fixing one -- confirmed live against jq
        // 1.7.1 for both directions (negating/trying a genuine Term stays
        // legal; wrapping a bare if/reduce/foreach does not).
        assert!(parse("-reduce (1,2,3) as $i (0;.+$i) as $z | $z").is_err());
        assert!(parse("try if true then 1 end as $z | $z").is_err());

        // `reduce`/`foreach`'s own dedicated `as` clause (parsed outside
        // `parse_binding`, via `parse_reduce_expr`/`parse_foreach_expr`
        // directly) carries the identical restriction on its own SOURCE
        // operand -- confirmed live, including nested one level deep.
        assert!(parse("reduce if true then (1,2) else (3,4) end as $i (0;.+$i)").is_err());
        assert!(parse("foreach if true then (1,2) else (3,4) end as $i (0;.+$i;.)").is_err());
        assert!(parse("reduce reduce (1,2) as $j (0;.+$j) as $i (0;.+$i)").is_err());
    }

    /// `reduce`/`foreach`'s init/update/extract and `until`/`while`'s
    /// cond/update now accept a bare comma like the other `Exp` bodies above
    /// — the evaluator implements jq's real fanout/fold rules for each slot
    /// (`eval_owned_expr_fork`/`finish_fork`, eval.rs), so #534's interim
    /// parse-error mitigation (this test used to assert these `is_err()`) is
    /// lifted.
    #[test]
    fn test_comma_accepted_in_reduce_foreach_until_while() {
        assert!(parse("reduce .[] as $x (0; .+$x, .)").is_ok());
        assert!(parse("reduce .[] as $x (0,1; .+$x)").is_ok());
        assert!(parse("foreach .[] as $x (0; .+$x, .)").is_ok());
        assert!(parse("foreach .[] as $x (0,1; .+$x)").is_ok());
        assert!(parse("foreach .[] as $x (0; .+$x; ., .*2)").is_ok());
        assert!(parse("until(.>1; .+1,.)").is_ok());
        assert!(parse("until(.>1,.>2; .+1)").is_ok());
        assert!(parse("while(.<3; .+1,.)").is_ok());
        assert!(parse("while(.<3,.<5; .+1)").is_ok());
    }

    /// #1201: `reduce`/`foreach`'s `as` clause parses a full destructuring
    /// pattern (object or array), not just a bare `$var` -- confirms the
    /// resulting AST actually carries a non-`Pattern::Var` pattern (a bare
    /// `is_ok()` check alone wouldn't distinguish "parsed the pattern
    /// correctly" from "silently produced some other, wrong AST shape").
    #[test]
    fn test_reduce_foreach_accept_full_pattern_1201() {
        let reduce_obj = parse("reduce .[] as {a: $a} (0; . + $a)").unwrap();
        assert!(matches!(
            reduce_obj,
            Expr::Reduce {
                ref patterns,
                ..
            } if matches!(patterns.as_slice(), [Pattern::Object(_)])
        ));

        let reduce_arr = parse("reduce .[] as [$a, $b] (0; . + $a + $b)").unwrap();
        assert!(matches!(
            reduce_arr,
            Expr::Reduce {
                ref patterns,
                ..
            } if matches!(patterns.as_slice(), [Pattern::Array(_)])
        ));

        let foreach_obj = parse("foreach .[] as {a: $a} (0; . + $a; .)").unwrap();
        assert!(matches!(
            foreach_obj,
            Expr::Foreach {
                ref patterns,
                ..
            } if matches!(patterns.as_slice(), [Pattern::Object(_)])
        ));

        // A bare `$var` still parses to `Pattern::Var`, not a regression.
        let reduce_var = parse("reduce .[] as $x (0; . + $x)").unwrap();
        assert!(matches!(
            reduce_var,
            Expr::Reduce { ref patterns, .. }
                if matches!(patterns.as_slice(), [Pattern::Var(v)] if v == "x")
        ));
    }

    #[test]
    fn test_comma_in_call_arguments() {
        // Builtin single-arg filter position: sort_by(.a,.b) (#155).
        assert_eq!(
            parse("sort_by(.a,.b)").unwrap(),
            Expr::Builtin(Builtin::SortBy(Box::new(Expr::Comma(vec![
                Expr::Field("a".into()),
                Expr::Field("b".into()),
            ]))))
        );

        // first(expr) with a comma-generator argument.
        assert_eq!(
            parse("first(1,2,3)").unwrap(),
            Expr::FirstExpr(Box::new(Expr::Comma(vec![
                Expr::Literal(Literal::number_literal("1".to_string())),
                Expr::Literal(Literal::number_literal("2".to_string())),
                Expr::Literal(Literal::number_literal("3".to_string())),
            ])))
        );

        // limit(n; expr) — the `expr` slot accepts comma.
        assert_eq!(
            parse("[limit(2;1,2,3,4)]").unwrap(),
            Expr::Array(Box::new(Expr::Limit {
                n: Box::new(Expr::Literal(Literal::number_literal("2".to_string()))),
                expr: Box::new(Expr::Comma(vec![
                    Expr::Literal(Literal::number_literal("1".to_string())),
                    Expr::Literal(Literal::number_literal("2".to_string())),
                    Expr::Literal(Literal::number_literal("3".to_string())),
                    Expr::Literal(Literal::number_literal("4".to_string())),
                ])),
            }))
        );

        // #2863: bare comma counts occupy one argument slot. Parentheses
        // preserve an explicit Paren node, but its child is the same count.
        for kw in ["limit", "skip", "nth"] {
            let bare = parse(&format!("{kw}(1,2; .)")).unwrap();
            let parenthesized = parse(&format!("{kw}((1,2); .)")).unwrap();
            let count = |expr: Expr| match expr {
                Expr::Limit { n, .. }
                | Expr::Builtin(Builtin::Skip(n, _) | Builtin::NthStream(n, _)) => *n,
                other => panic!("unexpected count expression: {other:?}"),
            };
            let bare_count = count(bare);
            assert_eq!(
                bare_count,
                Expr::Comma(vec![
                    Expr::Literal(Literal::number_literal("1".to_string())),
                    Expr::Literal(Literal::number_literal("2".to_string())),
                ]),
                "{kw}"
            );
            assert_eq!(
                count(parenthesized),
                Expr::Paren(Box::new(bare_count)),
                "{kw}"
            );
        }
        // #7474: a generator argument of `nth/1` is bound first, one value at a time.
        assert_eq!(
            parse("nth(1,2)").unwrap(),
            Expr::As {
                expr: Box::new(Expr::Comma(vec![
                    Expr::Literal(Literal::number_literal("1".to_string())),
                    Expr::Literal(Literal::number_literal("2".to_string())),
                ])),
                var: VALUE_ARG_VAR.to_string(),
                body: Box::new(Expr::Builtin(Builtin::Nth(Box::new(Expr::Var(
                    VALUE_ARG_VAR.to_string()
                ))))),
            }
        );

        // User-defined single-parameter function called with a comma
        // argument: def f(x): x; f(1,2).
        assert!(parse("def f(x): x; f(1,2)").is_ok());

        // Namespaced call argument position.
        assert!(parse("ns::f(1,2)").is_ok());
    }

    #[test]
    fn test_pipe_operator() {
        assert_eq!(
            parse(". | .foo").unwrap(),
            Expr::Pipe(vec![Expr::Identity, Expr::Field("foo".into()),].into())
        );
    }

    #[test]
    fn test_array_construction() {
        // Empty array
        let empty = parse("[]").unwrap();
        assert!(matches!(empty, Expr::Array(_)));

        // Array with elements
        let arr = parse("[.foo, .bar]").unwrap();
        match arr {
            Expr::Array(inner) => {
                assert!(matches!(*inner, Expr::Comma(_)));
            }
            _ => panic!("expected Array"),
        }

        // Array with iteration
        let iter_arr = parse("[.items[]]").unwrap();
        assert!(matches!(iter_arr, Expr::Array(_)));
    }

    #[test]
    fn test_object_construction() {
        // Empty object
        let empty = parse("{}").unwrap();
        assert_eq!(empty, Expr::Object(vec![]));

        // Object with entries
        let obj = parse("{name: .name, age: .age}").unwrap();
        match obj {
            Expr::Object(entries) => {
                assert_eq!(entries.len(), 2);
                assert_eq!(entries[0].key, ObjectKey::Literal("name".into()));
                assert_eq!(entries[1].key, ObjectKey::Literal("age".into()));
            }
            _ => panic!("expected Object"),
        }

        // Object shorthand
        let shorthand = parse("{foo, bar}").unwrap();
        match shorthand {
            Expr::Object(entries) => {
                assert_eq!(entries.len(), 2);
                assert_eq!(entries[0].key, ObjectKey::Literal("foo".into()));
                assert_eq!(entries[0].value, Expr::Field("foo".into()));
            }
            _ => panic!("expected Object"),
        }

        // Dynamic key
        let dynamic = parse("{(.key): .value}").unwrap();
        match dynamic {
            Expr::Object(entries) => {
                assert_eq!(entries.len(), 1);
                assert!(matches!(entries[0].key, ObjectKey::Expr(_)));
            }
            _ => panic!("expected Object"),
        }
    }

    /// #2677: an object *destructuring pattern*'s own key entry now accepts
    /// the same `(EXPR)`/interpolated-string computed-key shapes object
    /// *construction* already did (previous test) -- `PatternEntry.key`
    /// widened from a plain `String` to `ObjectKey`. Parse-acceptance only:
    /// evaluation of a computed pattern key still raises a dedicated "not
    /// yet supported" error (see `tests/jq_cli_tests.rs`'s
    /// `test_pattern_computed_key_parses_but_not_yet_evaluated_2677`) until
    /// the rest of this issue's plan lands.
    #[test]
    fn test_object_pattern_computed_key_2677() {
        let parenthesized = parse(". as {(.key): $q} | $q").unwrap();
        match parenthesized {
            Expr::AsPattern { patterns, .. } => {
                let [Pattern::Object(entries)] = patterns.as_slice() else {
                    panic!("expected a single Object pattern, got {patterns:?}");
                };
                assert_eq!(entries.len(), 1);
                assert!(matches!(entries[0].key, ObjectKey::Expr(_)));
                assert_eq!(entries[0].bind, None);
            }
            other => panic!("expected AsPattern, got {other:?}"),
        }

        let interpolated = parse(r#". as {"\(.k)": $q} | $q"#).unwrap();
        match interpolated {
            Expr::AsPattern { patterns, .. } => {
                let [Pattern::Object(entries)] = patterns.as_slice() else {
                    panic!("expected a single Object pattern, got {patterns:?}");
                };
                assert!(matches!(entries[0].key, ObjectKey::Expr(_)));
            }
            other => panic!("expected AsPattern, got {other:?}"),
        }

        // A plain (non-interpolated) string key still parses as `Literal`,
        // unaffected by widening `key` to `ObjectKey`.
        let literal = parse(r#". as {"a": $q} | $q"#).unwrap();
        match literal {
            Expr::AsPattern { patterns, .. } => {
                let [Pattern::Object(entries)] = patterns.as_slice() else {
                    panic!("expected a single Object pattern, got {patterns:?}");
                };
                assert_eq!(entries[0].key, ObjectKey::Literal("a".into()));
            }
            other => panic!("expected AsPattern, got {other:?}"),
        }

        // The `{$a}`/`{$a: P}` shorthands still key on the bound name
        // itself, always `Literal` -- never computed.
        let shorthand = parse(". as {$a} | $a").unwrap();
        match shorthand {
            Expr::AsPattern { patterns, .. } => {
                let [Pattern::Object(entries)] = patterns.as_slice() else {
                    panic!("expected a single Object pattern, got {patterns:?}");
                };
                assert_eq!(entries[0].key, ObjectKey::Literal("a".into()));
                assert_eq!(entries[0].bind, None);
                assert_eq!(entries[0].pattern, Pattern::Var("a".into()));
            }
            other => panic!("expected AsPattern, got {other:?}"),
        }
    }

    /// #3018: a *constant* non-string computed pattern key is refused at
    /// parse time the way jq 1.7.1's `check_object_key` refuses it — the
    /// whole table below was captured against `/usr/bin/jq` 1.7.1 and
    /// classified by exit path: compile-reject (exit 3, message), accept
    /// (parses fine, awaited by runtime) or runtime (exit 5). The same fold
    /// rules that classify a key also model jq's own `constant_fold`:
    /// literals (non-negative numbers — a leading `-` is jq's always-computed
    /// negation, so `(-1)`, `(-1-1)` and `(-2 * 5)` stay runtime), the ten
    /// arithmetic/comparison binops, all-const arrays/objects including
    /// `[]`/`{}`, and the `block_bind_referenced` def-drop.
    #[test]
    fn test_pattern_const_computed_key_folded_like_jq_3018() {
        // Compile-rejected: `Cannot use <kind> (<value>) as object key`.
        for (key, expected) in [
            ("{(1): $x}", "Cannot use number (1) as object key"),
            ("{(1+1): $x}", "Cannot use number (2) as object key"),
            ("{(5-10): $x}", "Cannot use number (-5) as object key"),
            ("{(1/2): $x}", "Cannot use number (0.5) as object key"),
            ("{(1%2): $x}", "Cannot use number (1) as object key"),
            (
                r#"{("a"=="a"): $x}"#,
                "Cannot use boolean (true) as object key",
            ),
            ("{(1>0): $x}", "Cannot use boolean (true) as object key"),
            ("{(null): $x}", "Cannot use null (null) as object key"),
            ("{([1+1]): $x}", "Cannot use array ([2]) as object key"),
            ("{([1,2]): $x}", "Cannot use array ([1,2]) as object key"),
            ("{([{}]): $x}", "Cannot use array ([{}]) as object key"),
            ("{([]): $x}", "Cannot use array ([]) as object key"),
            ("{({}): $x}", "Cannot use object ({}) as object key"),
            (
                r#"{( {"a":1} ) : $x}"#,
                "Cannot use object ({\"a\":1}) as object key",
            ),
            ("{(def g: 1; 1): $x}", "Cannot use number (1) as object key"),
            ("{((1+1)): $x}", "Cannot use number (2) as object key"),
            ("{(1-(1+1)): $x}", "Cannot use number (-1) as object key"),
        ] {
            let src = format!(". as {key} | .");
            let err = parse_program(&src).unwrap_err();
            assert_eq!(err.message, expected, "for key {key}");
        }

        // jq mode and yq mode share the pattern grammar (real yq has no
        // pattern keys at all, so yq needs `--jq-extensions` to reach it, #5433),
        // so both modes reject the same constants.
        let err =
            parse_program_with_mode_and_extensions(". as {(1): $x} | .", ParserMode::Yq, true)
                .unwrap_err();
        assert_eq!(err.message, "Cannot use number (1) as object key");
        let err = parse_program_with_mode(". as {(1): $x} | .", ParserMode::Yq).unwrap_err();
        assert!(err.message.contains("--jq-extensions"), "{}", err.message);
        // #5501: the pipe-of-a-constant rule reaches the yq-mode fold too.
        let err =
            parse_program_with_mode_and_extensions(". as {(1|.): $x} | .", ParserMode::Yq, true)
                .unwrap_err();
        assert_eq!(err.message, "Cannot use number (1) as object key");

        // Accept (parses for runtime evaluation): string constants and
        // genuinely computed keys -- a *string* const destructures by the
        // same folded key, so pretending it is constant changes nothing.
        for key in [
            r#"{("a"+"b"): $x}"#,
            r#"{("a" | tostring): $x}"#,
            "{(.k): $x}",
            "{$ENV: $x}",
            r#"{"\(.k)": $x}"#,
            "{(-1): $x}",
            "{(-1-1): $x}",
            "{(1 and 2): $x}",
            "{(def g: 1; g): $x}",
            "{(def g: 1; [g]): $x}",
            "{(1, 2): $x}",
        ] {
            assert!(
                parse_program(&format!(". as {key} | .")).is_ok(),
                "expected {key} to parse for runtime evaluation"
            );
        }
    }

    /// #5501: object *construction* refuses a constant non-string key at parse time in jq
    /// mode, with the same folding as a pattern key; a key jq cannot fold, and every key in
    /// yq mode (which stringifies a number), still parses for the evaluator to judge.
    #[test]
    fn test_object_construction_constant_key_is_a_compile_error_5501() {
        for (src, expected) in [
            ("{(0): 1}", "Cannot use number (0) as object key"),
            ("{a: 1, (1+1): 2}", "Cannot use number (2) as object key"),
            ("{(null): 1}", "Cannot use null (null) as object key"),
            ("{([1]): 1}", "Cannot use array ([1]) as object key"),
            ("{(1|.): 1}", "Cannot use number (1) as object key"),
            ("{(.|1): 1}", "Cannot use number (1) as object key"),
            ("{((.)|(1)|.): 1}", "Cannot use number (1) as object key"),
        ] {
            let err = parse_program(src).unwrap_err();
            assert_eq!(err.message, expected, "for {src}");
            assert!(
                parse_program_with_mode(src, ParserMode::Yq).is_ok(),
                "yq mode keeps {src} for the evaluator"
            );
        }
        for src in [
            r#"{("a"): 1}"#,
            r#"{("a"+"b"): 1}"#,
            "{(-1): 1}",
            "{(1, 2): 1}",
            "{(1|2): 1}",
            "{(.|.): 1}",
            "{(.k): 1}",
        ] {
            assert!(parse_program(src).is_ok(), "{src} is judged at run time");
        }
    }

    /// #2788: real jq's object-construction production alone accepts a
    /// single trailing comma before the closing `}` -- `{a:1,}` parses
    /// identically to `{a:1}`. Every trailing-comma shape here must parse
    /// to the exact same `Expr` its comma-free equivalent does (jq mode
    /// only; confirmed live that real yq rejects every one of them, `','
    /// expects 2 args but there is 1`).
    #[test]
    #[allow(clippy::literal_string_with_formatting_args)]
    fn test_object_construction_trailing_comma_2788() {
        for (with_comma, without_comma) in [
            ("{a:1,}", "{a:1}"),
            ("{a,}", "{a}"),
            (r#"{"a":1,}"#, r#"{"a":1}"#),
            ("{(.x):1,}", "{(.x):1}"),
            ("{a:1, }", "{a:1}"),
            ("{a:1,\n}", "{a:1}"),
        ] {
            assert_eq!(
                parse(with_comma).unwrap(),
                parse(without_comma).unwrap(),
                "`{with_comma}` should parse identically to `{without_comma}`"
            );
        }

        // A doubled comma still re-enters key parsing and hits the
        // existing error unchanged -- this fix only short-circuits a
        // single trailing comma, not "skip any run of commas".
        for src in ["{,}", "{a:1,,}", "{,a:1}"] {
            let err = parse(src).unwrap_err();
            assert!(
                err.to_string().contains("expected identifier"),
                "`{src}`: {err}"
            );
        }

        // yq mode: the same trailing comma stays rejected, matching real
        // yq (`',' expects 2 args but there is 1`) -- this extension is
        // jq-mode only.
        assert!(parse_with_mode(r#"{"a":1,}"#, ParserMode::Yq).is_err());
    }

    #[test]
    fn test_literals() {
        assert_eq!(parse("null").unwrap(), Expr::Literal(Literal::Null));
        assert_eq!(parse("true").unwrap(), Expr::Literal(Literal::Bool(true)));
        assert_eq!(parse("false").unwrap(), Expr::Literal(Literal::Bool(false)));
        assert_eq!(
            parse("42").unwrap(),
            Expr::Literal(Literal::number_literal("42".to_string()))
        );
        assert_eq!(
            parse("-123").unwrap(),
            Expr::Literal(Literal::number_literal("-123".to_string()))
        );
        assert_eq!(
            parse("2.5").unwrap(),
            Expr::Literal(Literal::number_literal("2.5".to_string()))
        );
        assert_eq!(
            parse("\"hello\"").unwrap(),
            Expr::Literal(Literal::String("hello".into()))
        );
        assert_eq!(
            parse("\"hello\\nworld\"").unwrap(),
            Expr::Literal(Literal::String("hello\nworld".into()))
        );
    }

    #[test]
    fn test_large_integer_literal_falls_back_to_float() {
        // A *positive* literal beyond i64 range degrades to a float like jq
        // (issue #166), but #1035 keeps the literal's own source spelling
        // rather than immediately collapsing it to a freshly-formatted f64
        // -- the value still *evaluates* as a float (see the
        // `from_number_literal` conversion), only the AST node's stored
        // text is unaffected here. A *negative* literal at the same
        // magnitude does not stay a bare `Literal` -- see
        // `test_negative_large_integer_literal_splits_or_folds_past_2_53_3044_3075`
        // -- since jq's own grammar always treats a leading `-` as unary
        // minus, computed, never a preserved literal (#3044).
        assert_eq!(
            parse("9999999999999999999").unwrap(),
            Expr::Literal(Literal::number_literal("9999999999999999999".to_string()))
        );
        // One past the boundary.
        assert_eq!(
            parse("9223372036854775808").unwrap(),
            Expr::Literal(Literal::number_literal("9223372036854775808".to_string()))
        );
        // Boundary value stays an exact integer.
        assert_eq!(
            parse("9223372036854775807").unwrap(),
            Expr::Literal(Literal::number_literal("9223372036854775807".to_string()))
        );
    }

    /// #7453: jq 1.8 keeps a negated literal a literal (jqlang/jq#3242), so
    /// the jq parser folds a negative number to the literal as written at
    /// every magnitude and spelling -- past `2^53`, past `i64`, a fraction, an
    /// exponent -- where #1035/#3044/#3075 split or rounded it as jq 1.7.1
    /// did. A zero negates to positive zero, keeping its spelling otherwise.
    /// yq keeps the literal as written, `-0` included.
    #[test]
    fn test_negative_literal_is_the_literal_as_written_7453() {
        for src in [
            "-123",
            "-9007199254740993",
            "-869389897822472004",
            "-9223372036854775808",
            "-9223372036854775809",
            "-9999999999999999999",
            "-1.500",
            "-1e2",
            "-1E1000",
            "-1e-400",
        ] {
            assert_eq!(
                parse(src).unwrap(),
                Expr::Literal(Literal::number_literal(src.to_string())),
                "`{src}`"
            );
        }
        for (src, repr, folded) in [
            ("-0", NumberRepr::Int(0), "0"),
            ("-00", NumberRepr::Int(0), "0"),
            ("-0.0", NumberRepr::Float(0.0), "0.0"),
            ("-0e5", NumberRepr::Float(0.0), "0e5"),
        ] {
            assert_eq!(
                parse(src).unwrap(),
                Expr::Literal(Literal::NumberLiteral(repr, folded.to_string())),
                "`{src}`"
            );
        }
        for src in ["-0", "-0.0", "-0e5"] {
            assert_eq!(
                parse_with_mode(src, ParserMode::Yq).unwrap(),
                Expr::Literal(Literal::number_literal(src.to_string())),
                "yq `{src}`"
            );
        }
    }

    /// A bare exponent marker with no digits after it (`1e`) is not a
    /// number Rust's own `f64`/`i64` parsers accept either -- confirmed
    /// against jq 1.7.1, which also rejects it with a parse error.
    #[test]
    fn test_bare_exponent_marker_with_no_digits_is_a_parse_error() {
        assert!(parse("1e").is_err());
        assert!(parse("1e+").is_err());
    }

    #[test]
    fn test_recursive_descent() {
        assert_eq!(parse("..").unwrap(), Expr::RecursiveDescent);
    }

    /// #5248: jq reads a bracket suffix straight after `..` as a postfix on the term, so it is
    /// the same expression as `(..)[0]?`, `.. | .[0]?` and its other bracket forms.
    #[test]
    fn test_recursive_descent_takes_a_bracket_suffix_in_jq_mode_5248() {
        for suffix in ["[0]?", "[]?", "[\"a\"]?", "[1:]?", " [0]?", " .a?"] {
            let direct =
                parse(&format!("..{suffix}")).unwrap_or_else(|e| panic!("..{suffix}: {e}"));
            assert_ne!(direct, Expr::RecursiveDescent, "..{suffix}");
            let piped = parse(&format!("(..){}", suffix.trim_start())).unwrap();
            // Same suffix, same chain: only the head differs (a paren round trip vs the bare term).
            let (Expr::Pipe(a), Expr::Pipe(b)) = (&direct, &piped) else {
                panic!("..{suffix} did not parse as a postfix chain: {direct:?}");
            };
            assert_eq!(a[1..], b[1..], "..{suffix}");
        }
    }

    #[test]
    fn test_parentheses() {
        let paren = parse("(.foo)").unwrap();
        match paren {
            Expr::Paren(inner) => {
                assert_eq!(*inner, Expr::Field("foo".into()));
            }
            _ => panic!("expected Paren"),
        }

        // Nested parentheses
        let nested = parse("((.foo))").unwrap();
        assert!(matches!(nested, Expr::Paren(_)));
    }

    #[test]
    fn test_complex_expressions() {
        // Comma inside array
        let expr = parse("[.a, .b, .c]").unwrap();
        assert!(matches!(expr, Expr::Array(_)));

        // Pipe inside parentheses
        let expr = parse("(.foo | .bar)").unwrap();
        assert!(matches!(expr, Expr::Paren(_)));

        // Object with complex values
        let expr = parse("{items: [.a, .b]}").unwrap();
        assert!(matches!(expr, Expr::Object(_)));
    }

    #[test]
    fn test_errors() {
        assert!(parse("").is_err());
        // Note: "foo" now parses as FuncCall{name:"foo", args:[]} - valid syntax for user functions
        assert!(parse(".[").is_err()); // unclosed bracket
        assert!(parse(".[1 2]").is_err()); // missing ']' after the key
        assert!(parse(".a.123").is_err()); // field starting with number
        assert!(matches!(parse(".123").unwrap(), Expr::Literal(_))); // a number, #5299
        assert!(parse("{").is_err()); // unclosed brace
        assert!(parse("[").is_err()); // unclosed bracket
        assert!(parse("\"unterminated").is_err()); // unterminated string
    }

    /// `ParseError`'s `Display` impl is what the CLI prints for every real
    /// syntax error (`jq_runner.rs`'s `eprintln!("jq: compile error: {e}")`),
    /// but nothing exercised it directly: the only source of a genuine parse
    /// error in the golden corpus was #534's now-lifted restriction against
    /// a comma in reduce/foreach/until/while's init/update/cond/extract
    /// slots (`test_comma_accepted_in_reduce_foreach_until_while` above).
    #[test]
    fn test_parse_error_display_includes_position_and_message() {
        let err = parse(".[").unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("parse error at position {}: {}", err.position, err.message)
        );
    }

    #[test]
    fn test_arithmetic() {
        // Addition
        let expr = parse(".a + .b").unwrap();
        assert!(matches!(
            expr,
            Expr::Arithmetic {
                op: ArithOp::Add,
                ..
            }
        ));

        // Subtraction
        let expr = parse(".a - .b").unwrap();
        assert!(matches!(
            expr,
            Expr::Arithmetic {
                op: ArithOp::Sub,
                ..
            }
        ));

        // Multiplication
        let expr = parse(".a * .b").unwrap();
        assert!(matches!(
            expr,
            Expr::Arithmetic {
                op: ArithOp::Mul(_),
                ..
            }
        ));

        // Division
        let expr = parse(".a / .b").unwrap();
        assert!(matches!(
            expr,
            Expr::Arithmetic {
                op: ArithOp::Div,
                ..
            }
        ));

        // Modulo
        let expr = parse(".a % .b").unwrap();
        assert!(matches!(
            expr,
            Expr::Arithmetic {
                op: ArithOp::Mod,
                ..
            }
        ));

        // Operator precedence: * before +
        let expr = parse(".a + .b * .c").unwrap();
        match expr {
            Expr::Arithmetic {
                op: ArithOp::Add,
                right,
                ..
            } => {
                assert!(matches!(
                    *right,
                    Expr::Arithmetic {
                        op: ArithOp::Mul(_),
                        ..
                    }
                ));
            }
            _ => panic!("expected Add with Mul on right"),
        }

        // Literals
        let expr = parse("1 + 2").unwrap();
        assert!(matches!(
            expr,
            Expr::Arithmetic {
                op: ArithOp::Add,
                ..
            }
        ));
    }

    #[test]
    fn test_comparison() {
        // Equality
        let expr = parse(".a == .b").unwrap();
        assert!(matches!(
            expr,
            Expr::Compare {
                op: CompareOp::Eq,
                ..
            }
        ));

        // Inequality
        let expr = parse(".a != .b").unwrap();
        assert!(matches!(
            expr,
            Expr::Compare {
                op: CompareOp::Ne,
                ..
            }
        ));

        // Less than
        let expr = parse(".a < .b").unwrap();
        assert!(matches!(
            expr,
            Expr::Compare {
                op: CompareOp::Lt,
                ..
            }
        ));

        // Less than or equal
        let expr = parse(".a <= .b").unwrap();
        assert!(matches!(
            expr,
            Expr::Compare {
                op: CompareOp::Le,
                ..
            }
        ));

        // Greater than
        let expr = parse(".a > .b").unwrap();
        assert!(matches!(
            expr,
            Expr::Compare {
                op: CompareOp::Gt,
                ..
            }
        ));

        // Greater than or equal
        let expr = parse(".a >= .b").unwrap();
        assert!(matches!(
            expr,
            Expr::Compare {
                op: CompareOp::Ge,
                ..
            }
        ));
    }

    /// #5293: jq ranks `//` *looser* than the assignment operators (`%right "//"` before
    /// `%nonassoc '=' ...` in `parser.y`) and yq ranks it tighter (42 against 40), so the same
    /// text is two trees.
    #[test]
    fn alternative_against_assignment_follows_the_mode_5293() {
        fn is_assignment(expr: &Expr) -> bool {
            matches!(
                expr,
                Expr::Assign { .. }
                    | Expr::Update { .. }
                    | Expr::CompoundAssign { .. }
                    | Expr::AlternativeAssign { .. }
            )
        }
        for source in [
            ".b = .a // 1",
            ".b |= .a // 1",
            ".b += .a // 1",
            ".b //= .a // 1",
        ] {
            // jq: `(assignment) // 1`.
            let jq = parse_with_mode(source, ParserMode::Jq).unwrap();
            assert!(
                matches!(&jq, Expr::Alternative(left, right)
                    if is_assignment(left) && matches!(right.as_ref(), Expr::Literal(_))),
                "jq: `{source}`: {jq:?}"
            );
            // yq: the assignment's value is the `//`. `//=` is jq's, so it needs the flag (#6981).
            let yq = parse_with_mode_and_extensions(source, ParserMode::Yq, true).unwrap();
            assert!(
                matches!(&yq, Expr::Assign { value, .. }
                    | Expr::CompoundAssign { value, .. }
                    | Expr::AlternativeAssign { value, .. }
                    | Expr::Update { filter: value, .. }
                    if matches!(value.as_ref(), Expr::Alternative(..))),
                "yq: `{source}`: {yq:?}"
            );
        }
        // The left side of an assignment stops before a `//` too, and a chain of `//` stays one.
        let jq = parse_with_mode(".a // .b = 1", ParserMode::Jq).unwrap();
        assert!(
            matches!(&jq, Expr::Alternative(_, right) if is_assignment(right)),
            "{jq:?}"
        );
        let jq = parse_with_mode(".a = 1 // 2 // 3", ParserMode::Jq).unwrap();
        assert!(
            matches!(&jq, Expr::Alternative(left, _) if matches!(left.as_ref(), Expr::Alternative(..))),
            "{jq:?}"
        );
        // `//=` is an assignment operator, not a `//`.
        let jq = parse_with_mode(".a //= 1 // 2", ParserMode::Jq).unwrap();
        assert!(
            matches!(&jq, Expr::Alternative(left, _) if matches!(left.as_ref(), Expr::AlternativeAssign { .. })),
            "{jq:?}"
        );
    }

    /// #6981: yq has no `/=`, `%=` or `//=` (it reads `/`, `%` or `//` with a missing operand and
    /// stops), so yq mode refuses them unless `--jq-extensions` is on; jq mode always accepts
    /// them. `+=`, `-=`, `*=` and `|=` are yq's own and need no flag.
    #[test]
    fn compound_assignments_yq_lacks_are_gated_6981() {
        for op in ["/=", "%=", "//="] {
            let source = format!(".a {op} 2");
            let err = parse_with_mode(&source, ParserMode::Yq)
                .expect_err("yq mode without the flag must refuse the operator");
            assert!(
                err.message
                    .contains(&format!("\"{op}\" is not part of yq's syntax"))
                    && err.message.contains("--jq-extensions"),
                "{op}: {err:?}"
            );
            assert_eq!(err.position, 3, "{op}: the error is at the operator");
            assert!(
                matches!(
                    parse_with_mode_and_extensions(&source, ParserMode::Yq, true),
                    Ok(Expr::CompoundAssign { .. } | Expr::AlternativeAssign { .. })
                ),
                "{op}: --jq-extensions accepts it"
            );
            assert!(
                parse_with_mode(&source, ParserMode::Jq).is_ok(),
                "{op}: jq mode accepts it"
            );
        }
        for op in ["+=", "-=", "*=", "|="] {
            let source = format!(".a {op} 2");
            assert!(
                parse_with_mode(&source, ParserMode::Yq).is_ok(),
                "{op}: yq's own operator needs no flag"
            );
        }
        // The operators as arithmetic are yq's, and so is `//`.
        for source in [".a / 2", ".a % 2", ".a // 2", ".a /2", ".a|=.//2"] {
            assert!(
                parse_with_mode(source, ParserMode::Yq).is_ok(),
                "{source}: arithmetic is not an assignment"
            );
        }
    }

    /// #5298: an interpolated or formatted string is an object key, and with no value it is
    /// shorthand for indexing with itself -- when it is surely one value.
    #[test]
    fn interpolated_string_object_keys_5298() {
        let jq = |source: &str| parse_with_mode(source, ParserMode::Jq);
        let first_key_is_expr = |source: &str| matches!(jq(source), Ok(Expr::Object(entries)) if matches!(entries[0].key, ObjectKey::Expr(_)));
        let first_value_indexes_dot = |source: &str| {
            matches!(jq(source), Ok(Expr::Object(entries))
                if matches!(&entries[0].value, Expr::IndexExpr { target, .. } if **target == Expr::Identity))
        };
        for source in [
            r#"{"a\(1)": 2}"#,
            r#"{@base64 "x\(.k)": 2}"#,
            r#"{"a\(1,2)": 3}"#,
        ] {
            assert!(first_key_is_expr(source), "{source}");
        }
        for source in [
            r#"{"a\(1)"}"#,
            r#"{@base64 "x\(.k)"}"#,
            r#"{"p\(.a|tostring)\(.b + 1)"}"#,
            r#"{"a\((.a))\(-.b)"}"#,
            r#"{"q\n\"\\\(.a)"}"#,
        ] {
            assert!(first_key_is_expr(source), "{source}");
            assert!(first_value_indexes_dot(source), "{source}");
        }
        // A string that may yield several values still takes the shorthand (#5323): it is rebuilt
        // around a variable bound to the key's output, so the object is no `Expr::Object`.
        for source in [
            r#"{"a\(1,2)"}"#,
            r#"{"a\(.xs[])"}"#,
            r#"{"a\(empty)"}"#,
            r#"{"a\(foo)"}"#,
            r#"{b: 1, "a\(1,2)", c: 2}"#,
        ] {
            assert!(
                matches!(jq(source), Ok(Expr::Paren(inner)) if matches!(*inner, Expr::As { .. } | Expr::Pipe(_))),
                "{source}: {:?}",
                jq(source)
            );
        }
        // A bare format is no key, an unterminated string is still an error, and a plain string key
        // stays a literal one.
        assert!(jq("{@base64}").is_err());
        assert!(jq(r#"{"abc"#).is_err());
        assert!(matches!(
            jq(r#"{"a"}"#),
            Ok(Expr::Object(entries)) if matches!(&entries[0].key, ObjectKey::Literal(name) if name == "a")
        ));
    }

    #[test]
    fn test_boolean_operators() {
        // AND
        let expr = parse(".a and .b").unwrap();
        assert!(matches!(expr, Expr::And(_, _)));

        // OR
        let expr = parse(".a or .b").unwrap();
        assert!(matches!(expr, Expr::Or(_, _)));

        // NOT
        let expr = parse("not").unwrap();
        assert!(matches!(expr, Expr::Not));

        // Chained: and before or
        let expr = parse(".a or .b and .c").unwrap();
        match expr {
            Expr::Or(_, right) => {
                assert!(matches!(*right, Expr::And(_, _)));
            }
            _ => panic!("expected Or with And on right"),
        }
    }

    #[test]
    fn test_alternative() {
        let expr = parse(".foo // \"default\"").unwrap();
        assert!(matches!(expr, Expr::Alternative(_, _)));

        // Chained alternatives
        let expr = parse(".a // .b // .c").unwrap();
        match expr {
            Expr::Alternative(left, _) => {
                assert!(matches!(*left, Expr::Alternative(_, _)));
            }
            _ => panic!("expected nested Alternative"),
        }
    }

    #[test]
    fn test_mixed_operators() {
        // Complex expression: comparison in alternative
        let expr = parse(".a > 0 // false").unwrap();
        assert!(matches!(expr, Expr::Alternative(_, _)));

        // Pipe with operators
        let expr = parse(".a | . + 1").unwrap();
        assert!(matches!(expr, Expr::Pipe(_)));

        // Boolean with comparison
        let expr = parse(".a > 0 and .b < 10").unwrap();
        assert!(matches!(expr, Expr::And(_, _)));
    }

    // Phase 3 tests: Conditionals and Control Flow

    #[test]
    fn test_if_then_else() {
        // Basic if-then-else
        let expr = parse("if .a then .b else .c end").unwrap();
        assert!(matches!(expr, Expr::If { .. }));

        // If with complex condition
        let expr = parse("if .x > 0 then \"positive\" else \"non-positive\" end").unwrap();
        match expr {
            Expr::If { cond, .. } => {
                assert!(matches!(
                    *cond,
                    Expr::Compare {
                        op: CompareOp::Gt,
                        ..
                    }
                ));
            }
            _ => panic!("expected If"),
        }

        // Nested if
        let expr = parse("if .a then if .b then 1 else 2 end else 3 end").unwrap();
        match expr {
            Expr::If { then_branch, .. } => {
                assert!(matches!(*then_branch, Expr::If { .. }));
            }
            _ => panic!("expected If"),
        }
    }

    #[test]
    fn test_if_elif() {
        // if-elif-else
        let expr = parse("if .a then 1 elif .b then 2 else 3 end").unwrap();
        match expr {
            Expr::If { else_branch, .. } => {
                // elif is desugared to nested if
                assert!(matches!(*else_branch, Expr::If { .. }));
            }
            _ => panic!("expected If"),
        }

        // Multiple elif
        let expr = parse("if .a then 1 elif .b then 2 elif .c then 3 else 4 end").unwrap();
        match expr {
            Expr::If { else_branch, .. } => match *else_branch {
                Expr::If { else_branch, .. } => {
                    assert!(matches!(*else_branch, Expr::If { .. }));
                }
                _ => panic!("expected nested If"),
            },
            _ => panic!("expected If"),
        }
    }

    #[test]
    fn test_if_no_else() {
        // if without else desugars to `else .`, per jq 1.7's own definition.
        let expr = parse("if .a then .b end").unwrap();
        match expr {
            Expr::If { else_branch, .. } => {
                assert!(matches!(*else_branch, Expr::Identity));
            }
            _ => panic!("expected If"),
        }
    }

    #[test]
    fn test_try_catch() {
        // try with catch
        let expr = parse("try .foo catch \"default\"").unwrap();
        match expr {
            Expr::Try { catch, .. } => {
                assert!(catch.is_some());
            }
            _ => panic!("expected Try"),
        }

        // try without catch
        let expr = parse("try .foo").unwrap();
        match expr {
            Expr::Try { catch, .. } => {
                assert!(catch.is_none());
            }
            _ => panic!("expected Try"),
        }

        // try with complex expression
        let expr = parse("try .missing? catch null").unwrap();
        assert!(matches!(expr, Expr::Try { .. }));
    }

    #[test]
    fn test_error() {
        // error without message
        let expr = parse("error").unwrap();
        match expr {
            Expr::Error(msg) => {
                assert!(msg.is_none());
            }
            _ => panic!("expected Error"),
        }

        // error with message
        let expr = parse("error(\"something went wrong\")").unwrap();
        match expr {
            Expr::Error(msg) => {
                assert!(msg.is_some());
            }
            _ => panic!("expected Error"),
        }

        // error with expression message
        let expr = parse("error(.message)").unwrap();
        match expr {
            Expr::Error(msg) => {
                assert!(msg.is_some());
            }
            _ => panic!("expected Error"),
        }
    }

    #[test]
    fn test_control_flow_in_expressions() {
        // if in array construction
        let expr = parse("[if .a then 1 else 2 end]").unwrap();
        assert!(matches!(expr, Expr::Array(_)));

        // try in pipe
        let expr = parse(".foo | try . catch null").unwrap();
        assert!(matches!(expr, Expr::Pipe(_)));

        // if with arithmetic
        let expr = parse("if .x > 0 then .x * 2 else .x end").unwrap();
        assert!(matches!(expr, Expr::If { .. }));
    }

    #[test]
    fn test_quoted_field_access() {
        // Basic quoted field access
        assert_eq!(parse(".\"my-key\"").unwrap(), Expr::Field("my-key".into()));
        assert_eq!(
            parse(".\"with spaces\"").unwrap(),
            Expr::Field("with spaces".into())
        );
        assert_eq!(
            parse(".\"special@chars!\"").unwrap(),
            Expr::Field("special@chars!".into())
        );

        // Empty string key
        assert_eq!(parse(".\"\"").unwrap(), Expr::Field(String::new()));

        // Quoted field in chained access
        assert_eq!(
            parse(".foo.\"bar-baz\"").unwrap(),
            Expr::Pipe(vec![Expr::Field("foo".into()), Expr::Field("bar-baz".into()),].into())
        );

        // Multiple quoted fields chained
        assert_eq!(
            parse(".\"a-b\".\"c-d\"").unwrap(),
            Expr::Pipe(vec![Expr::Field("a-b".into()), Expr::Field("c-d".into()),].into())
        );

        // Mix of quoted and unquoted fields
        assert_eq!(
            parse(".foo.\"my-key\".bar").unwrap(),
            Expr::Pipe(
                vec![
                    Expr::Field("foo".into()),
                    Expr::Field("my-key".into()),
                    Expr::Field("bar".into()),
                ]
                .into()
            )
        );
    }

    /// A constant key must still fold to the static chain element it always
    /// produced, so the hot `.foo.bar[0]` path and every `Field`/`Index` match
    /// site are untouched by #360.
    ///
    /// #1088 changed what a float-spelled key *carries*, never whether it
    /// folds: `.[1.0]` is still a static component, now with the spelling
    /// `path()` has to report. An integer-spelled key is untouched -- there
    /// is nothing to preserve, so its `key` stays `None`, and `.[0]`
    /// staying `Expr::index(0)` is what keeps the hot path hot.
    #[test]
    fn test_index_key_constant_folding() {
        assert_eq!(parse(".[0]").unwrap(), Expr::index(0));
        assert_eq!(parse(".[-1]").unwrap(), Expr::index(-1));
        assert_eq!(
            parse(".[1.0]").unwrap(),
            Expr::Index {
                idx: 1,
                key: Some(NumberKey::Literal(1.0, "1.0".into())),
            }
        );
        // `1e0` is the same value spelled differently, and jq echoes the
        // spelling, so the two must not collapse onto one component.
        assert_eq!(
            parse(".[1e0]").unwrap(),
            Expr::Index {
                idx: 1,
                key: Some(NumberKey::Literal(1.0, "1e0".into())),
            }
        );
        assert_eq!(parse(".[\"a\"]").unwrap(), Expr::Field("a".into()));
        // Parenthesised constants fold too — `.[("a")]` is `.a`.
        assert_eq!(parse(".[(\"a\")]").unwrap(), Expr::Field("a".into()));
        assert_eq!(parse(".[ \"a\" ]").unwrap(), Expr::Field("a".into()));

        // A fractional index cannot be a static component (jq truncates it at
        // evaluation), so it stays dynamic.
        assert!(matches!(parse(".[1.7]").unwrap(), Expr::IndexExpr { .. }));
        // `null`/`true`/`{}` must reach the evaluator to produce jq's runtime
        // `Cannot index …`, so they must not fold into a parse error.
        for src in [".[null]", ".[true]", ".[{}]"] {
            assert!(
                matches!(parse(src).unwrap(), Expr::IndexExpr { .. }),
                "{src} should parse as a computed index"
            );
        }
    }

    /// #3044 review follow-up: `fold_index_key`'s `-1 * <literal>` arm used
    /// to fold straight through to an exact `Expr::Index`/slice bound for
    /// *any* `Int`-sourced magnitude, including one past
    /// `jq_int_within_exact_f64_range` -- bypassing the rounding #3044 gave
    /// every other spelling of a large negative literal (`arith_negate`,
    /// and the parser's own `-1 * <literal>` split this same arm sees
    /// through). `path(.[-869389897822472004])` stayed `[-869389897822472004]`
    /// after #3044 landed elsewhere, where real jq (and every other
    /// spelling in this crate) already gave `[-869389897822472000]`. A
    /// magnitude within range (the common case, `.[-1]`) must keep folding
    /// exactly, unaffected -- `test_index_key_constant_folding` above
    /// already pins that.
    #[test]
    fn test_negative_index_and_slice_bound_past_2_53_fold_to_static_7453() {
        // #7453: jq 1.8 keeps `-869389897822472004` the literal, so its path
        // component keeps every digit (`path(.[-869389897822472004])` is
        // `[-869389897822472004]` in jq 1.8.2), and the index folds to the
        // static `Expr::Index` like any in-range one. #3044 kept it dynamic
        // to pick up jq 1.7.1's rounding.
        assert_eq!(
            parse(".[-869389897822472004]").unwrap(),
            Expr::index(-869389897822472004)
        );
        assert!(matches!(
            parse(".[-869389897822472004:]").unwrap(),
            Expr::Slice {
                start: Some(-869389897822472004),
                ..
            }
        ));
        assert!(matches!(
            parse(".[:-869389897822472004]").unwrap(),
            Expr::Slice {
                end: Some(-869389897822472004),
                ..
            }
        ));
        assert_eq!(
            parse(".[-9007199254740993]").unwrap(),
            Expr::index(-9007199254740993)
        );
    }

    /// Both slice bounds accept the same spellings.
    ///
    /// Parsing only the first bound as an expression let `.[(1):3]` compile
    /// while `.[1:(3)]` did not — an asymmetry with no grammar behind it, and
    /// invisible unless a test writes the same constant on both sides.
    #[test]
    fn test_slice_bounds_accept_the_same_spellings() {
        let expected = Expr::slice(Some(1), Some(3));
        for src in [".[1:3]", ".[(1):3]", ".[1:(3)]"] {
            assert_eq!(parse(src).unwrap(), expected, "`{src}`");
        }
        // #1326: a float-spelled bound (even a whole-valued one) keeps its
        // own spelling in `path()` output, so it folds with that bound's
        // key populated -- only the unaffected bound stays `None`.
        assert_eq!(
            parse(".[1.0:3]").unwrap(),
            Expr::Slice {
                start: Some(1),
                end: Some(3),
                start_key: Some(SliceBoundKey::Number(NumberKey::Literal(1.0, "1.0".into()))),
                end_key: None,
            }
        );
        assert_eq!(
            parse(".[1:3.0]").unwrap(),
            Expr::Slice {
                start: Some(1),
                end: Some(3),
                start_key: None,
                end_key: Some(SliceBoundKey::Number(NumberKey::Literal(3.0, "3.0".into()))),
            }
        );

        // Open bounds too, including the negative that only the `[:n]` branch
        // ever sees.
        for (src, expected) in [
            (".[:-2]", (None, Some(-2))),
            (".[:(-2)]", (None, Some(-2))),
            (".[-2:]", (Some(-2), None)),
        ] {
            let (start, end) = expected;
            assert_eq!(parse(src).unwrap(), Expr::slice(start, end), "`{src}`");
        }

        // A bound that does not fold to a literal becomes `Expr::SliceExpr`
        // instead of a parse error (#499), on either side, and independently
        // of whether the other bound folds.
        assert_eq!(
            parse(".[$a:1]").unwrap(),
            Expr::slice_by(
                Expr::Identity,
                Some(Expr::Var("a".into())),
                Some(Expr::Literal(Literal::number_literal("1".to_string()))),
            )
        );
        assert_eq!(
            parse(".[1:$b]").unwrap(),
            Expr::slice_by(
                Expr::Identity,
                Some(Expr::Literal(Literal::number_literal("1".to_string()))),
                Some(Expr::Var("b".into())),
            )
        );
        assert_eq!(
            parse(".[:$b]").unwrap(),
            Expr::slice_by(Expr::Identity, None, Some(Expr::Var("b".into())))
        );
    }

    /// #8424: a literal `null` slice bound is an absent one in jq mode, seen through parens, so the
    /// slice is the static `Expr::Slice` the absent spelling builds, not a runtime
    /// `Expr::SliceExpr` (a dynamic path target). A bound that is not a literal stays a runtime
    /// one, and so does every `null` bound in yq mode, whose lexer decides its own spellings.
    #[test]
    fn a_null_slice_bound_folds_to_an_absent_one_8424() {
        for (spelled, absent) in [
            (".[null:2]", ".[:2]"),
            (".[(null):2]", ".[:2]"),
            (".[1:null]", ".[1:]"),
            (".[null:-1]", ".[:-1]"),
            (".a[null:2]", ".a[:2]"),
            (".[null:2]?", ".[:2]?"),
        ] {
            assert_eq!(
                parse(spelled).unwrap(),
                parse(absent).unwrap(),
                "`{spelled}`"
            );
        }
        assert_eq!(parse(".[null:null]").unwrap(), Expr::slice(None, None));
        assert!(matches!(
            parse(".[null:$b]").unwrap(),
            Expr::SliceExpr {
                start: None,
                end: Some(_),
                ..
            }
        ));
        assert!(matches!(
            parse_with_mode(".[null:2]", ParserMode::Yq).unwrap(),
            Expr::SliceExpr { .. }
        ));
    }

    /// #1035: a negative float/exponent index or slice bound still folds to
    /// the static `Expr::Index`/`Expr::Slice` fast path, not a runtime
    /// `IndexExpr`/`DynamicSlice` -- the jq-mode negative-literal split
    /// (`-1.0` -> `-1 * 1.0`) must not defeat `fold_index_key`'s constant
    /// folding, which only sees through `Expr::Literal`/`Expr::Paren`
    /// unless taught this specific `Arithmetic` shape too.
    #[test]
    fn test_1035_negative_float_index_and_slice_bound_still_fold_to_static() {
        // #7453: jq 1.8 keeps a negated literal a literal (jqlang/jq#3242),
        // so a negated key keeps its spelling like a positive one:
        // `path(.[-1.0])` is `[-1.0]` in jq 1.8.2 (`[-1]` in 1.7.1, #1088).
        assert_eq!(
            parse(".[-1.0]").unwrap(),
            Expr::Index {
                idx: -1,
                key: Some(NumberKey::Literal(-1.0, "-1.0".into())),
            }
        );
        assert_eq!(
            parse(".[-1e0]").unwrap(),
            Expr::Index {
                idx: -1,
                key: Some(NumberKey::Literal(-1.0, "-1e0".into())),
            }
        );
        // #1326: the slice-bound sibling of the index case above:
        // `path(.[-3.0:-1.0])` is `[{"start":-3.0,"end":-1.0}]` in jq 1.8.2.
        assert_eq!(
            parse(".[-3.0:-1.0]").unwrap(),
            Expr::Slice {
                start: Some(-3),
                end: Some(-1),
                start_key: Some(SliceBoundKey::Number(NumberKey::Literal(
                    -3.0,
                    "-3.0".into()
                ))),
                end_key: Some(SliceBoundKey::Number(NumberKey::Literal(
                    -1.0,
                    "-1.0".into()
                ))),
            }
        );
        // A non-integral negative float still can't fold -- same as the
        // positive case, it must go through the evaluator to truncate the
        // way jq does.
        assert!(matches!(parse(".[-1.5]").unwrap(), Expr::IndexExpr { .. }));
    }

    /// #1061: `i64::MAX as f64` rounds *up* to `2^63` (`i64::MAX` itself isn't
    /// exactly representable as `f64`), so a `<=` bound let `.[2^63]` fold to
    /// `Expr::index(i64::MAX)` -- silently one lower than what was written,
    /// with no error or truncation notice. The fix must reject the whole
    /// `[2^63, +inf)` range (both the nearest-representable spellings, since
    /// `9223372036854775807.0` and `9223372036854775808.0` round to the same
    /// `f64`) while still folding every value strictly below it, through both
    /// the plain-float and the source-text-preserving `NumberLiteral` arms.
    #[test]
    fn test_1061_i64_max_boundary_no_longer_off_by_one() {
        assert!(matches!(
            parse(".[9223372036854775808.0]").unwrap(),
            Expr::IndexExpr { .. }
        ));
        // Same `f64` bit pattern as the value above (`i64::MAX` rounds up to
        // `2^63`), so it must be rejected too, not just the round-numbered
        // spelling.
        assert!(matches!(
            parse(".[9223372036854775807.0]").unwrap(),
            Expr::IndexExpr { .. }
        ));
        // Exponent-notation spelling goes through the `NumberLiteral` arm,
        // not the plain-`Float` arm -- both need the same fix.
        assert!(matches!(
            parse(".[9223372036854775808e0]").unwrap(),
            Expr::IndexExpr { .. }
        ));

        // A value strictly below the boundary still takes the fast path
        // (carrying a `key` since #1088 -- same `idx`, plus the spelling
        // `path()` reports).
        assert_eq!(
            parse(".[9223372036854774784.0]").unwrap(),
            Expr::Index {
                idx: 9223372036854774784,
                key: Some(NumberKey::Literal(
                    9223372036854774784.0,
                    "9223372036854774784.0".into()
                )),
            }
        );
        assert_eq!(
            parse(".[9223372036854774784e0]").unwrap(),
            Expr::Index {
                idx: 9223372036854774784,
                key: Some(NumberKey::Literal(
                    9223372036854774784.0,
                    "9223372036854774784e0".into()
                )),
            }
        );
    }

    /// #1061 (review follow-up): negating `fold_index_key(right)`'s result in
    /// the `-1 * <literal>` desugar arm has no `i64::MIN` guard on its own --
    /// `i64::MIN`'s magnitude (`2^63`) is one larger than `i64::MAX`'s, so
    /// `-i64::MIN` overflows `i64`. That's reachable two ways: the intended
    /// negative-float-literal spelling (`.[-9223372036854775808.0]`, whose
    /// magnitude is a `NumberLiteral` that parses to exactly `i64::MAX as
    /// f64`), and separately, unrelated to any float spelling at all, a bare
    /// `Literal::Int(i64::MIN)` reaching this arm as `right` (ordinary jq
    /// multiplication with a `Literal::Int(-1)` on the left -- reachable from
    /// real source via a leading-zero integer like `-01`, since that spelling
    /// fails JSON's number grammar and falls back to a bare `Literal::Int`
    /// rather than the source-text-preserving `NumberLiteral`). Both must
    /// fall through to a runtime `IndexExpr` instead of folding to a wrong
    /// value (previously a silent two's-complement wrap in release builds,
    /// or a debug-build panic).
    #[test]
    fn test_1061_negating_i64_min_does_not_overflow() {
        // #7453: `-9223372036854775808.0` is the literal `i64::MIN`, with no
        // negation left to overflow, so it folds to the static index.
        assert!(matches!(
            parse(".[-9223372036854775808.0]").unwrap(),
            Expr::Index { idx: i64::MIN, .. }
        ));
        assert!(matches!(
            parse(".[-9223372036854775808e0]").unwrap(),
            Expr::Index { idx: i64::MIN, .. }
        ));
        // The `right` operand need not come from the negative-literal split
        // at all -- any `-1 * <literal>` shape matches the same arm.
        assert!(matches!(
            parse(".[-01 * -9223372036854775808]").unwrap(),
            Expr::IndexExpr { .. }
        ));

        // Every other magnitude on this path still negates correctly --
        // one `f64` ULP below the boundary above, so distinct from it
        // (`9223372036854775807.0` isn't usable here: it rounds to the same
        // `f64` as `2^63` and collapses onto the boundary case rather than
        // testing a separate value). `test_1035_...` above already covers
        // the ordinary case through the intended desugar path (`.[-1.0]`
        // etc.), so this only needs the one large-but-safe magnitude.
        assert_eq!(
            parse(".[-9223372036854774784.0]").unwrap(),
            Expr::Index {
                idx: -9223372036854774784,
                key: Some(NumberKey::Literal(
                    -9223372036854774784.0,
                    "-9223372036854774784.0".into()
                )),
            }
        );
    }

    /// #1061: `finish_slice`'s bounds fold through `fold_slice_bound`, which
    /// itself delegates to `fold_index_key` -- so a slice bound at either
    /// boundary must inherit the same fix as a bare index, not just be
    /// exercised at the index call site.
    #[test]
    fn test_1061_boundary_fix_applies_to_slice_bounds_too() {
        // A slice's upper bound at `2^63` can't fold, same as an index.
        assert!(matches!(
            parse(".[1:9223372036854775808.0]").unwrap(),
            Expr::SliceExpr { .. }
        ));
        // A slice's lower bound at `i64::MIN` is a literal since #7453, so
        // nothing is negated and it folds to the static slice, same as an
        // index.
        assert!(matches!(
            parse(".[-9223372036854775808.0:]").unwrap(),
            Expr::Slice {
                start: Some(i64::MIN),
                ..
            }
        ));
    }

    /// The nesting shape is what encodes jq's key scoping: every key in a
    /// postfix chain is evaluated against the chain's input, which a flat
    /// `Pipe` cannot express (it is also what an explicit `|` lowers to).
    #[test]
    fn test_dynamic_index_shapes() {
        assert_eq!(
            parse(".[$k]").unwrap(),
            Expr::index_by(Expr::Identity, Expr::Var("k".into()))
        );

        // `.a[.k]`: the key hangs off the node, not off `.a`.
        assert_eq!(
            parse(".a[.k]").unwrap(),
            Expr::index_by(Expr::Field("a".into()), Expr::Field("k".into()))
        );

        // `.[.k][.k]` nests, so both keys see the same input.
        assert_eq!(
            parse(".[.k][.k]").unwrap(),
            Expr::index_by(
                Expr::index_by(Expr::Identity, Expr::Field("k".into())),
                Expr::Field("k".into())
            )
        );

        // `.a[.k].b[.j]`: the second target is the whole chain so far.
        assert_eq!(
            parse(".a[.k].b[.j]").unwrap(),
            Expr::index_by(
                Expr::Pipe(
                    vec![
                        Expr::index_by(Expr::Field("a".into()), Expr::Field("k".into())),
                        Expr::Field("b".into()),
                    ]
                    .into()
                ),
                Expr::Field("j".into())
            )
        );

        // Bracket contents parse at comma precedence (#155).
        assert_eq!(
            parse(".[1,2]").unwrap(),
            Expr::index_by(
                Expr::Identity,
                Expr::Comma(vec![
                    Expr::Literal(Literal::number_literal("1".to_string())),
                    Expr::Literal(Literal::number_literal("2".to_string())),
                ])
            )
        );

        // `?` wraps the whole node, not the key.
        assert_eq!(
            parse(".[$k]?").unwrap(),
            Expr::index_by(Expr::Identity, Expr::Var("k".into())).optional()
        );
    }

    /// Same nesting shape as `test_dynamic_index_shapes`, for slice bounds
    /// that don't fold to a literal (#499): `SliceExpr` carries its own
    /// `target` for the same reason `IndexExpr` does — a bound is evaluated
    /// against the chain's input, not against the target's output.
    #[test]
    fn test_dynamic_slice_shapes() {
        assert_eq!(
            parse(".[$a:$b]").unwrap(),
            Expr::slice_by(
                Expr::Identity,
                Some(Expr::Var("a".into())),
                Some(Expr::Var("b".into())),
            )
        );

        // `.a[.k1:.k2]`: the bounds hang off the node, not off `.a`.
        assert_eq!(
            parse(".a[.k1:.k2]").unwrap(),
            Expr::slice_by(
                Expr::Field("a".into()),
                Some(Expr::Field("k1".into())),
                Some(Expr::Field("k2".into())),
            )
        );

        // `.a[.k1:.k2].b[.j1:.j2]`: the second target is the whole chain so far.
        assert_eq!(
            parse(".a[.k1:.k2].b[.j1:.j2]").unwrap(),
            Expr::slice_by(
                Expr::Pipe(
                    vec![
                        Expr::slice_by(
                            Expr::Field("a".into()),
                            Some(Expr::Field("k1".into())),
                            Some(Expr::Field("k2".into())),
                        ),
                        Expr::Field("b".into()),
                    ]
                    .into()
                ),
                Some(Expr::Field("j1".into())),
                Some(Expr::Field("j2".into())),
            )
        );

        // `?` wraps the whole node, not a bound.
        assert_eq!(
            parse(".[$a:$b]?").unwrap(),
            Expr::slice_by(
                Expr::Identity,
                Some(Expr::Var("a".into())),
                Some(Expr::Var("b".into())),
            )
            .optional()
        );

        // A dynamic bound composes with an `IndexExpr` target and vice versa.
        assert_eq!(
            parse(".[.k][$a:$b]").unwrap(),
            Expr::slice_by(
                Expr::index_by(Expr::Identity, Expr::Field("k".into())),
                Some(Expr::Var("a".into())),
                Some(Expr::Var("b".into())),
            )
        );
    }

    /// `.a.[k]` — jq's older spelling, where a dot precedes the bracket — takes
    /// a separate branch of the postfix loop from `.a[k]`. Both have to attach
    /// the bracket to the chain the same way, or a computed key written with
    /// the dot would silently read its key from `.a` instead of from the input.
    #[test]
    fn test_dot_before_bracket_matches_the_bare_bracket() {
        for (dotted, bare) in [
            (".a.[0]", ".a[0]"),
            (r#".a.["k"]"#, r#".a["k"]"#),
            (".a.[.k]", ".a[.k]"),
            (".a.[$k]?", ".a[$k]?"),
            (".a.[]", ".a[]"),
        ] {
            assert_eq!(
                parse(dotted).unwrap(),
                parse(bare).unwrap(),
                "`{dotted}` should parse identically to `{bare}`"
            );
        }
    }

    #[test]
    fn test_bracket_string_notation() {
        // Basic bracket string notation
        assert_eq!(
            parse(".[\"my-key\"]").unwrap(),
            Expr::Field("my-key".into())
        );
        assert_eq!(
            parse(".[\"with spaces\"]").unwrap(),
            Expr::Field("with spaces".into())
        );

        // Empty string key
        assert_eq!(parse(".[\"\"]").unwrap(), Expr::Field(String::new()));

        // Bracket string in chained access
        assert_eq!(
            parse(".foo[\"bar-baz\"]").unwrap(),
            Expr::Pipe(vec![Expr::Field("foo".into()), Expr::Field("bar-baz".into()),].into())
        );

        // Multiple bracket notations chained
        assert_eq!(
            parse(".[\"a-b\"][\"c-d\"]").unwrap(),
            Expr::Pipe(vec![Expr::Field("a-b".into()), Expr::Field("c-d".into()),].into())
        );

        // Mix of bracket and dot notation
        assert_eq!(
            parse(".foo[\"my-key\"].bar").unwrap(),
            Expr::Pipe(
                vec![
                    Expr::Field("foo".into()),
                    Expr::Field("my-key".into()),
                    Expr::Field("bar".into()),
                ]
                .into()
            )
        );
    }

    #[test]
    fn test_optional_quoted_field() {
        // Optional quoted field access
        assert_eq!(
            parse(".\"my-key\"?").unwrap(),
            Expr::Optional(Box::new(Expr::Field("my-key".into())))
        );

        // Optional bracket string notation
        assert_eq!(
            parse(".[\"my-key\"]?").unwrap(),
            Expr::Optional(Box::new(Expr::Field("my-key".into())))
        );
    }

    #[test]
    fn test_yq_mode_kebab_case() {
        // In Yq mode, bare kebab-case identifiers are allowed
        assert_eq!(
            parse_with_mode(".my-key", ParserMode::Yq).unwrap(),
            Expr::Field("my-key".into())
        );
        assert_eq!(
            parse_with_mode(".foo-bar-baz", ParserMode::Yq).unwrap(),
            Expr::Field("foo-bar-baz".into())
        );

        // Chained kebab-case
        assert_eq!(
            parse_with_mode(".my-key.other-key", ParserMode::Yq).unwrap(),
            Expr::Pipe(
                vec![
                    Expr::Field("my-key".into()),
                    Expr::Field("other-key".into()),
                ]
                .into()
            )
        );

        // Mix of kebab-case and regular identifiers
        assert_eq!(
            parse_with_mode(".foo.my-key.bar", ParserMode::Yq).unwrap(),
            Expr::Pipe(
                vec![
                    Expr::Field("foo".into()),
                    Expr::Field("my-key".into()),
                    Expr::Field("bar".into()),
                ]
                .into()
            )
        );

        // Kebab-case with array index
        assert_eq!(
            parse_with_mode(".my-key[0]", ParserMode::Yq).unwrap(),
            Expr::Pipe(vec![Expr::Field("my-key".into()), Expr::index(0),].into())
        );

        // Kebab-case with optional
        assert_eq!(
            parse_with_mode(".my-key?", ParserMode::Yq).unwrap(),
            Expr::Optional(Box::new(Expr::Field("my-key".into())))
        );
    }

    /// #2800: in yq mode `*` and a leading digit belong to an unquoted field name, so `.ab*`,
    /// `.*`, `.*c`, `.a*2` and `.1` are keys (the pattern ones wildcard generators) where a spaced
    /// `*` is a product; jq mode is unchanged.
    #[test]
    fn test_yq_bare_wildcard_and_digit_fields_2800() {
        let yq = |s: &str| parse_with_mode(s, ParserMode::Yq).unwrap();
        let wildcard = |p: &str| Expr::index_by(Expr::Identity, Expr::yq_wildcard_keys(p));
        for (src, expected) in [
            (".ab*", wildcard("ab*")),
            (".*", wildcard("*")),
            (".*c", wildcard("*c")),
            (".a**", wildcard("a**")),
            (".a*b", wildcard("a*b")),
            (".a*2", wildcard("a*2")),
            (".1", Expr::Field("1".into())),
            (".12ab", Expr::Field("12ab".into())),
        ] {
            assert_eq!(yq(src), expected, "{src}");
        }
        // The optional marker still follows a wildcard name, and a gap still makes a product.
        assert_eq!(yq(".ab*?"), Expr::Optional(Box::new(wildcard("ab*"))));
        for src in [".a * 2", ".a *2", ". * 2", ".a *= 2"] {
            let parsed = yq(src);
            assert!(
                matches!(
                    parsed,
                    Expr::Arithmetic { .. } | Expr::Assign { .. } | Expr::CompoundAssign { .. }
                ),
                "{src} parses as {parsed:?}"
            );
        }
        // `.a*=2` is `.a* = 2`: the `=` ends the name.
        assert!(matches!(yq(".a*=2"), Expr::Assign { .. }));
        // jq mode keeps `*` an operator and has no digit-leading field: `.1` is the number
        // 0.1 (#5299), and after a term it is a syntax error.
        let jq = |s: &str| parse_with_mode(s, ParserMode::Jq);
        assert!(matches!(jq(".a*2").unwrap(), Expr::Arithmetic { .. }));
        assert!(matches!(jq(".1").unwrap(), Expr::Literal(_)));
        assert!(jq(".a.1").is_err());
    }

    #[test]
    fn test_yq_merge_flags_non_assign() {
        // Plain `*` still parses with default (all-false) flags.
        assert_eq!(
            parse_with_mode(".a * .b", ParserMode::Yq).unwrap(),
            Expr::Arithmetic {
                op: ArithOp::Mul(MergeFlags::default()),
                left: Box::new(Expr::Field("a".into())),
                right: Box::new(Expr::Field("b".into())),
                settle: ArithSettleMemo::default(),
            }
        );

        // Single flags.
        let cases: &[(&str, MergeFlags)] = &[
            (
                "*+",
                MergeFlags {
                    append_arrays: true,
                    ..Default::default()
                },
            ),
            (
                "*?",
                MergeFlags {
                    only_existing: true,
                    ..Default::default()
                },
            ),
            (
                "*n",
                MergeFlags {
                    only_new: true,
                    ..Default::default()
                },
            ),
            (
                "*d",
                MergeFlags {
                    deep_merge_arrays: true,
                    ..Default::default()
                },
            ),
            (
                "*c",
                MergeFlags {
                    clobber_tags: true,
                    ..Default::default()
                },
            ),
        ];
        for (op, expected_flags) in cases {
            let expr = parse_with_mode(&format!(".a {op} .b"), ParserMode::Yq).unwrap();
            assert_eq!(
                expr,
                Expr::Arithmetic {
                    op: ArithOp::Mul(*expected_flags),
                    left: Box::new(Expr::Field("a".into())),
                    right: Box::new(Expr::Field("b".into())),
                    settle: ArithSettleMemo::default(),
                },
                "parsing '.a {op} .b'"
            );
        }

        // Combined flags, and order/duplicates don't matter.
        let combined = MergeFlags {
            append_arrays: true,
            deep_merge_arrays: true,
            ..Default::default()
        };
        for op in ["*+d", "*d+", "*++dd"] {
            let expr = parse_with_mode(&format!(".a {op} .b"), ParserMode::Yq).unwrap();
            assert_eq!(
                expr,
                Expr::Arithmetic {
                    op: ArithOp::Mul(combined),
                    left: Box::new(Expr::Field("a".into())),
                    right: Box::new(Expr::Field("b".into())),
                    settle: ArithSettleMemo::default(),
                },
                "parsing '.a {op} .b'"
            );
        }

        // All five flags combined.
        let expr = parse_with_mode(".a *+?ndc .b", ParserMode::Yq).unwrap();
        assert_eq!(
            expr,
            Expr::Arithmetic {
                op: ArithOp::Mul(MergeFlags {
                    append_arrays: true,
                    only_existing: true,
                    only_new: true,
                    deep_merge_arrays: true,
                    clobber_tags: true,
                }),
                left: Box::new(Expr::Field("a".into())),
                right: Box::new(Expr::Field("b".into())),
                settle: ArithSettleMemo::default(),
            }
        );
    }

    #[test]
    fn test_yq_merge_flags_assign() {
        // Plain `*=` still parses with default (all-false) flags.
        assert_eq!(
            parse_with_mode(".a *= .b", ParserMode::Yq).unwrap(),
            Expr::CompoundAssign {
                op: AssignOp::Mul(MergeFlags::default()),
                path: Box::new(Expr::Field("a".into())),
                value: Box::new(Expr::Field("b".into())),
            }
        );

        // Flags go after '=', e.g. `*=+`, `*=nd`, order/duplicates don't matter.
        let combined = MergeFlags {
            only_new: true,
            deep_merge_arrays: true,
            ..Default::default()
        };
        for op in ["*=nd", "*=dn", "*=nnd"] {
            let expr = parse_with_mode(&format!(".a {op} .b"), ParserMode::Yq).unwrap();
            assert_eq!(
                expr,
                Expr::CompoundAssign {
                    op: AssignOp::Mul(combined),
                    path: Box::new(Expr::Field("a".into())),
                    value: Box::new(Expr::Field("b".into())),
                },
                "parsing '.a {op} .b'"
            );
        }

        // `*+=` (flags BEFORE '=') is NOT the assign spelling — real yq
        // doesn't recognize it either (it's a dyadic-operator arity error
        // there). We should at least fail to parse it as a merge-assign;
        // exact error text need not match real yq.
        assert!(parse_with_mode(".a *+= .b", ParserMode::Yq).is_err());
    }

    #[test]
    fn test_yq_merge_flags_unknown_char_is_error() {
        // An unrecognized flag character is a lex/parse error, same as real yq.
        assert!(parse_with_mode(".a *=x .b", ParserMode::Yq).is_err());
        assert!(parse_with_mode(".a *x .b", ParserMode::Yq).is_err());
    }

    #[test]
    fn test_jq_mode_rejects_merge_flags() {
        // Real jq has no merge-flag syntax at all — jq mode must not
        // recognize these tokens, regardless of what yq mode does. `+`
        // can't start an expression, so `.a *+ .b` stays a genuine parse
        // error.
        assert!(parse(".a *+ .b").is_err());
        // `.a *=n .b`, by contrast, is NOT a parse error in jq mode (#2237
        // review correction, verified live against jq 1.7.1): jq's own
        // grammar has no flag-scanning special case after `*=` at all, so
        // `n` simply starts an ordinary expression -- `.a *= (n.b)`, an
        // identifier call `n` with postfix field access `.b`. Real jq
        // parses this successfully too and only fails later, at name
        // resolution (`n/0 is not defined`) -- a stage this `parse()`
        // function doesn't perform. The pre-#2237 assertion here held only
        // because of the very postfix-chaining gap #2237's review found and
        // fixed (`n` parsed, but the trailing `.b` was left unconsumed,
        // failing the overall parse for an unrelated reason).
        assert!(parse(".a *=n .b").is_ok());

        // Plain `*`/`*=` still work in jq mode, with default (all-false) flags.
        assert_eq!(
            parse(".a * .b").unwrap(),
            Expr::Arithmetic {
                op: ArithOp::Mul(MergeFlags::default()),
                left: Box::new(Expr::Field("a".into())),
                right: Box::new(Expr::Field("b".into())),
                settle: ArithSettleMemo::default(),
            }
        );
        assert_eq!(
            parse(".a *= .b").unwrap(),
            Expr::CompoundAssign {
                op: AssignOp::Mul(MergeFlags::default()),
                path: Box::new(Expr::Field("a".into())),
                value: Box::new(Expr::Field("b".into())),
            }
        );
    }

    #[test]
    fn test_yq_mode_keys_returns_document_order() {
        // In yq mode, `keys` returns document order (like yq), not sorted (like jq)
        // This matches yq's behavior where key order is preserved
        assert_eq!(
            parse_with_mode("keys", ParserMode::Yq).unwrap(),
            Expr::Builtin(Builtin::KeysUnsorted)
        );

        // In jq mode (default), `keys` returns sorted order
        assert_eq!(parse("keys").unwrap(), Expr::Builtin(Builtin::Keys));

        // keys_unsorted is available in both modes for explicit document order (yq mode: with the flag)
        assert_eq!(
            parse_with_mode_and_extensions("keys_unsorted", ParserMode::Yq, true).unwrap(),
            Expr::Builtin(Builtin::KeysUnsorted)
        );
        // yq has no `keys_unsorted` (#4808), so yq mode refuses it without the flag.
        assert!(parse_with_mode("keys_unsorted", ParserMode::Yq).is_err());
        assert_eq!(
            parse("keys_unsorted").unwrap(),
            Expr::Builtin(Builtin::KeysUnsorted)
        );
    }

    /// #5447: whitespace after a `.` ends the identity in jq mode (`. .a` is a suffix, `. a` is a
    /// syntax error); yq mode keeps its own whitespace rules after a dot (#798, #4237).
    #[test]
    fn test_jq_whitespace_after_a_dot_is_not_part_of_the_next_token_5447() {
        for source in [
            ". .a",
            ". .\"a\"",
            ". .[\"a\"]",
            ".a . \"b\"",
            ". as $x | $x",
        ] {
            assert!(
                parse_with_mode(source, ParserMode::Jq).is_ok(),
                "jq mode must accept `{source}`"
            );
        }
        for source in [". a", ". true", ".a. b", ".a . b", ". .."] {
            assert!(
                parse_with_mode(source, ParserMode::Jq).is_err(),
                "jq mode must reject `{source}`"
            );
        }
        // yq's lexer ends the identity at the gap too (#5452), with or without the flag.
        for extensions in [false, true] {
            assert!(parse_with_mode_and_extensions(". a", ParserMode::Yq, extensions).is_err());
        }
    }

    /// #5444: yq's lexer has no `@text` or `@html` token and no bare `env` (it has `env(NAME)`),
    /// so yq mode refuses them unless `--jq-extensions` is set. A format *name* is not a keyword,
    /// so `every_parsed_keyword_is_classified_for_the_jq_extensions_gate_1887` cannot see one:
    /// this pins each name the format parser accepts. jq mode accepts all of them.
    #[test]
    fn test_yq_format_names_and_bare_env_are_classified_for_the_gate_5444() {
        // yq's own formats, plus `@dsv`, which is wholly new syntax and stays unconditional.
        for source in [
            "@json",
            "@uri",
            "@csv",
            "@tsv",
            "@base64",
            "@base64d",
            "@sh",
            "@urid",
            "@yaml",
            "@props",
            r#"@dsv(",")"#,
            "env(HOME)",
            "strenv(HOME)",
        ] {
            assert!(
                parse_with_mode(source, ParserMode::Yq).is_ok(),
                "yq mode must accept `{source}` without the flag"
            );
        }
        for source in ["@text", "@html", "env", "env.HOME", "[env]"] {
            let err = parse_with_mode(source, ParserMode::Yq).unwrap_err();
            assert!(
                err.message.contains("is not part of yq's syntax"),
                "`{source}`: {}",
                err.message
            );
            assert!(
                parse_with_mode_and_extensions(source, ParserMode::Yq, true).is_ok(),
                "--jq-extensions must accept `{source}`"
            );
            assert!(
                parse_with_mode(source, ParserMode::Jq).is_ok(),
                "jq mode must accept `{source}`"
            );
        }
    }

    /// #1512: yq mode rejects jq-only builtins real yq's lexer lacks by
    /// default, and `parse_program_with_mode_and_extensions(.., true)`
    /// (the `--jq-extensions` CLI flag's parser-level counterpart) accepts
    /// them. jq mode is unaffected either way -- it already accepts this
    /// whole surface unconditionally, gate or no gate.
    ///
    /// `input`/`inputs`/`input_line_number` (#1507) are deliberately *not*
    /// in this list: unlike everything here, `--jq-extensions` never makes
    /// them parse in yq mode -- see
    /// `test_yq_input_builtins_rejected_in_yq_mode_regardless_of_extensions_1507`
    /// below.
    #[test]
    fn test_yq_mode_rejects_jq_only_builtins_unless_jq_extensions_1512() {
        let cases: &[(&str, &str)] = &[
            ("IN", "IN(1)"),
            ("ltrimstr", r#"ltrimstr("a")"#),
            ("splits", r#"splits(",")"#),
            ("gsub", r#"gsub("a";"b")"#),
            ("scan", r#"scan("a")"#),
            ("tostream", "tostream"),
            ("transpose", "transpose"),
            ("fromstream", "fromstream(.)"),
            ("truncate_stream", "truncate_stream(.)"),
            ("getpath", "getpath([])"),
            ("leaf_paths", "leaf_paths"),
            ("paths", "paths"),
            ("isnan", "isnan"),
            ("infinite", "infinite"),
            ("debug", "debug"),
            ("isempty", "isempty(empty)"),
            ("limit", "limit(1; .)"),
            ("skip", "skip(1; .)"),
            ("asin", "0.5 | asin"),
            ("acosh", "1.5 | acosh"),
            ("abs", "(-1.5) | abs"),
            ("trunc", "1.5 | trunc"),
            ("isinfinite", "1 | isinfinite"),
            ("nan", "nan"),
            // #3042's libm family, one of each arity.
            ("cbrt", "8 | cbrt"),
            ("frexp", "8 | frexp"),
            ("significand", "8 | significand"),
            ("ldexp", "ldexp(3; 2)"),
            ("fmax", "fmax(1; 2)"),
            ("fma", "fma(2; 3; 4)"),
            // #2005: `any`/`all` are real yq tokens; only the predicate forms are jq's.
            ("any(f)", "any(. > 3)"),
            ("all(f)", "all(. > 0)"),
            ("any(f)", "any(.[]; . > 3)"),
            ("all(f)", "all(.[]; . > 0)"),
        ];

        for (name, filter) in cases {
            let rejected = parse_program_with_mode(filter, ParserMode::Yq);
            assert!(
                rejected.is_err(),
                "`{name}` should be rejected in yq mode by default, got: {rejected:?}"
            );
            let message = &rejected.unwrap_err().message;
            assert!(
                message.contains("--jq-extensions"),
                "`{name}`'s rejection message should mention --jq-extensions, got: {message}"
            );

            assert!(
                parse_program_with_mode_and_extensions(filter, ParserMode::Yq, true).is_ok(),
                "`{name}` should parse in yq mode once --jq-extensions is enabled"
            );

            assert!(
                parse_program_with_mode(filter, ParserMode::Jq).is_ok(),
                "`{name}` should parse in jq mode regardless of the yq-only gate"
            );
        }
    }

    /// #3966: `any_c(f)` / `all_c(f)` are yq's own predicate forms, so they parse in yq mode with
    /// no `--jq-extensions` and keep their arguments as written (the second slot is the first
    /// extra argument of `any_c(f; g)`), and jq mode, which has no such builtin, leaves them an
    /// ordinary call. A name that merely starts with them is not them.
    #[test]
    fn test_yq_any_c_all_c_parse_in_yq_mode_only_3966() {
        let yq = |s: &str| parse_with_mode(s, ParserMode::Yq);
        for (filter, any, extra) in [
            ("any_c(. > 3)", true, false),
            ("all_c(. > 3)", false, false),
            ("any_c(.; .)", true, true),
            ("all_c(.; .; .)", false, true),
            ("any_c (. > 3)", true, false),
        ] {
            let parsed = yq(filter);
            assert!(
                matches!(&parsed, Ok(Expr::Builtin(Builtin::AnyC(_, e))) if any && e.is_some() == extra)
                    || matches!(&parsed, Ok(Expr::Builtin(Builtin::AllC(_, e))) if !any && e.is_some() == extra),
                "{filter:?} should parse as the builtin with extra={extra}, got {parsed:?}"
            );
            assert!(
                !matches!(
                    parse_with_mode(filter, ParserMode::Jq),
                    Ok(Expr::Builtin(Builtin::AnyC(..) | Builtin::AllC(..)))
                ),
                "{filter:?} is not a jq builtin"
            );
        }
        assert!(yq("any_c").is_err(), "bare `any_c` needs its argument");
        // ...and an argument list that never closes is an error, with or without extra ones
        for open in ["any_c(. > 3", "all_c(. > 3; 1", "any_c(.; ."] {
            assert!(yq(open).is_err(), "{open:?} has no closing parenthesis");
        }
        assert!(
            !matches!(
                yq("any_cat(. > 3)"),
                Ok(Expr::Builtin(Builtin::AnyC(..) | Builtin::AllC(..)))
            ),
            "`any_cat` is a different name"
        );
    }

    /// #2683: real yq's lexer rejects `module`/`import`/`include`
    /// (`invalid input text`, v4.53.3) and yq mode has no loader, so the
    /// directive is a parse error there, with or without `--jq-extensions`.
    /// jq mode keeps parsing all three, and `.import`/`{"include": 1}` stay
    /// ordinary field names in both.
    #[test]
    fn test_yq_rejects_module_import_include_directives_2683() {
        for filter in [
            r#"include "m"; length"#,
            r#"import "m" as m; length"#,
            r#"import "m" as $d; length"#,
            r#"include "m" {search: "./"}; length"#,
            "module {}; length",
            r#"  include "m"; .a"#,
        ] {
            for extensions in [false, true] {
                let err =
                    parse_program_with_mode_and_extensions(filter, ParserMode::Yq, extensions)
                        .unwrap_err();
                assert!(
                    err.message.contains("is not part of yq's syntax")
                        && err.message.contains("no module system"),
                    "{filter:?} (extensions: {extensions}): {err:?}"
                );
            }
            assert!(
                parse_program_with_mode(filter, ParserMode::Jq).is_ok(),
                "jq mode keeps the directive: {filter:?}"
            );
        }
        for filter in [".import", ".include.module", r#"{"include": 1}"#] {
            assert!(
                parse_program_with_mode(filter, ParserMode::Yq).is_ok(),
                "{filter:?} is a plain field name, not a directive"
            );
        }
    }

    /// #1890: in yq mode `-` followed by an identifier character continues the
    /// identifier, so a name that merely starts with a keyword (`sin-approx`,
    /// `length-of-thing`, `not-x`) is not that keyword; spaced or trailing
    /// `-` stays subtraction, and jq mode never continues an identifier.
    #[test]
    fn test_yq_hyphenated_ident_is_not_a_keyword_prefix_1890() {
        // The call is to the hyphenated name, not to the `sin` builtin plus
        // a subtraction, and not the `--jq-extensions` gate on `sin`.
        for filter in [
            "def sin-approx: 99; sin-approx",
            "def length-of-thing: 1; length-of-thing",
            "def not-x: 99; not-x",
            "def if-x: 1; if-x",
            "def input-foo: 1; input-foo",
        ] {
            let program = parse_program_with_mode_and_extensions(filter, ParserMode::Yq, true)
                .unwrap_or_else(|e| panic!("{filter:?}: {e:?}"));
            let name = filter.split(':').next().unwrap().trim_start_matches("def ");
            let dump = format!("{:?}", program.expr);
            assert!(
                dump.contains(&format!("\"{name}\"")),
                "{filter:?} should call `{name}`: {dump}"
            );
        }
        // Without the flag the rejection is for `def`/the call, never for the
        // builtin whose spelling the identifier happens to start with.
        let err = parse_program_with_mode("def sin-approx: 99; sin-approx", ParserMode::Yq)
            .err()
            .map(|e| e.message);
        assert!(
            !err.as_deref().is_some_and(|m| m.contains("\"sin\"")),
            "{err:?}"
        );
        // Operators and structural words keep the plain boundary: yq answers
        // `true and-1` (and `or-1`) with `true`.
        for filter in ["true and-1", "true or-1", "true and -1"] {
            assert!(
                parse_program_with_mode(filter, ParserMode::Yq).is_ok(),
                "{filter:?}"
            );
        }
        // Spaced and jq-mode `-` is still subtraction / a boundary.
        for filter in ["length - 1", ".a | length - 1"] {
            assert!(
                parse_program_with_mode(filter, ParserMode::Yq).is_ok(),
                "{filter:?}"
            );
        }
        // A `-` straight before a digit is a negative number in yq's lexer, so after `length` it
        // is a second value, which yq refuses as `bad expression` (#7998).
        for filter in ["length -1", ".a | length -1"] {
            let err = parse_program_with_mode(filter, ParserMode::Yq).err();
            assert_eq!(
                err.map(|e| e.message).as_deref(),
                Some("bad expression, please check expression syntax"),
                "{filter:?}"
            );
        }
        let jq = parse_program_with_mode("length-1", ParserMode::Jq).unwrap();
        assert!(matches!(jq.expr, Expr::Arithmetic { .. }), "{:?}", jq.expr);
    }

    /// #2005: the `any`/`all` gate is on the *call*, read before its arguments, so what the
    /// rejection says and where it points do not depend on what is inside the parentheses.
    /// Bare `any`/`all` are real yq tokens and parse in yq mode with no flag.
    #[test]
    fn test_yq_any_all_gate_names_the_call_not_its_arguments_2005() {
        for (filter, position) in [
            ("any(any(. > 1))", 0),
            ("all(any(. > 1))", 0),
            ("any(min_by(.a))", 0),
            ("any(. > 3", 0),
            ("[1] | all(.[]; any)", 6),
        ] {
            let err = parse_program_with_mode(filter, ParserMode::Yq).unwrap_err();
            assert!(
                err.message.contains("is not part of yq's syntax") && err.position == position,
                "{filter:?}: {err:?}"
            );
            let name = if filter.contains("all(") && !filter.starts_with("any") {
                "\"all(f)\""
            } else {
                "\"any(f)\""
            };
            assert!(err.message.contains(name), "{filter:?}: {err:?}");
        }
        for filter in ["any", "all", "[.[] | any]", "any | not"] {
            assert!(
                parse_program_with_mode(filter, ParserMode::Yq).is_ok(),
                "bare form {filter:?} should parse in yq mode by default"
            );
        }
    }

    /// #1507: `input`/`inputs`/`input_line_number` are the one jq-only
    /// class `--jq-extensions` does not unlock, unlike every name in
    /// [`test_yq_mode_rejects_jq_only_builtins_unless_jq_extensions_1512`]
    /// above. Routing them through that same flag-gated mechanism once
    /// reopened #1507's own bug one layer down: passing the flag let the
    /// keyword parse, so an *unreached* branch went right back to silently
    /// succeeding, since `input_builtins_unsupported_in_yq_mode`
    /// (`src/jq/eval.rs`) only fires when the builtin is actually
    /// evaluated. Rejecting in the parser unconditionally, regardless of
    /// the flag, closes that gap by construction.
    #[test]
    fn test_yq_input_builtins_rejected_in_yq_mode_regardless_of_extensions_1507() {
        for (name, filter) in [
            ("input", "input"),
            ("inputs", "inputs"),
            ("input_line_number", "input_line_number"),
        ] {
            for extensions in [false, true] {
                let rejected =
                    parse_program_with_mode_and_extensions(filter, ParserMode::Yq, extensions);
                assert!(
                    rejected.is_err(),
                    "`{name}` should be rejected in yq mode (extensions={extensions}), got: {rejected:?}"
                );
                let message = &rejected.unwrap_err().message;
                assert!(
                    message.contains("not supported in yq mode"),
                    "`{name}`'s rejection message should say it's not supported in yq mode, got: {message}"
                );
                assert!(
                    !message.contains("--jq-extensions"),
                    "`{name}`'s rejection should not suggest --jq-extensions, since it never helps: {message}"
                );
            }

            assert!(
                parse_program_with_mode(filter, ParserMode::Jq).is_ok(),
                "`{name}` should still parse in jq mode"
            );
        }
    }

    #[test]
    fn test_jq_mode_kebab_case_is_subtraction() {
        // In Jq mode (default), .foo-bar is parsed as .foo minus bar
        let expr = parse(".foo-bar").unwrap();
        match expr {
            Expr::Arithmetic {
                left, op, right, ..
            } => {
                assert_eq!(*left, Expr::Field("foo".into()));
                assert_eq!(op, ArithOp::Sub);
                // 'bar' is parsed as a bare identifier - FuncCall or Var
                match &*right {
                    Expr::FuncCall { name, .. } => {
                        assert_eq!(name, "bar");
                    }
                    Expr::Var(name) => {
                        assert_eq!(name, "bar");
                    }
                    other => panic!("expected FuncCall or Var, got {other:?}"),
                }
            }
            _ => panic!("expected subtraction, got {expr:?}"),
        }
    }

    #[test]
    fn test_comments() {
        // Inline comment at end
        assert_eq!(parse(".foo # comment").unwrap(), Expr::Field("foo".into()));

        // Comment on its own line
        assert_eq!(parse("# comment\n.foo").unwrap(), Expr::Field("foo".into()));

        // Multiple comments
        assert_eq!(
            parse("# first\n.foo # second").unwrap(),
            Expr::Field("foo".into())
        );

        // Comment between expressions
        assert_eq!(
            parse(".foo # get foo\n| .bar # then bar").unwrap(),
            Expr::Pipe(vec![Expr::Field("foo".into()), Expr::Field("bar".into()),].into())
        );

        // Comment with special characters
        assert_eq!(
            parse(".foo # comment with $pecial ch@rs!").unwrap(),
            Expr::Field("foo".into())
        );

        // Empty comment
        assert_eq!(
            parse(".foo #\n| .bar").unwrap(),
            Expr::Pipe(vec![Expr::Field("foo".into()), Expr::Field("bar".into()),].into())
        );

        // Comment-only input should fail (no expression)
        assert!(parse("# just a comment").is_err());

        // Hash in string is not a comment
        assert_eq!(
            parse("\"hello # world\"").unwrap(),
            Expr::Literal(Literal::String("hello # world".into()))
        );
    }

    #[test]
    fn test_parse_error_paths() {
        // #3357: an unknown @format is no longer a jq-mode parse error --
        // jq's own grammar defers that check to runtime. See
        // test_unknown_format_defers_to_runtime_in_jq_mode_3357 for the
        // full behavior; yq mode still rejects it here, unchanged.
        assert!(parse_with_mode("@foobar", ParserMode::Yq)
            .unwrap_err()
            .message
            .contains("unknown format"));
        // Invalid escape inside a string literal: jq's JSON decoder's message for the run (#7445).
        assert_eq!(
            parse(r#""\q""#).unwrap_err().message,
            "Invalid escape at line 1, column 4 (while parsing '\"\\q\"')"
        );
        // Unexpected character where an expression is expected.
        assert!(parse("%").is_err());
        // Array index/slice: expected ']' or ':'.
        assert!(parse(".[1 2]").is_err());
        // Object: expected ',' or '}'.
        assert!(parse("{a: 1 c: 2}").is_err());
        // Grouping: expected ')', found another char.
        assert!(parse("(.foo]").is_err());
        // Grouping: expected ')', found end of input.
        assert!(parse("(.foo").is_err());
    }

    #[test]
    fn test_parse_number_exponent_sign() {
        // Exercises the optional +/- sign branch in exponent parsing.
        assert!(parse("1e+5").is_ok());
        assert!(parse("1e-5").is_ok());
    }

    /// A `Pattern` nested past `MAX_PATTERN_DEPTH` returns a clean
    /// `ParseError` instead of overflowing the stack -- regression test for
    /// #1240 (`. as {a: {a: {a: ...}}} | ...` reachable from query text
    /// alone, no input document needed).
    #[test]
    fn test_pattern_depth_limit_returns_parse_error_not_overflow_1240() {
        let n = MAX_PATTERN_DEPTH + 10;
        let object_pattern = format!("{}$x{}", "{a: ".repeat(n), "}".repeat(n));
        let err = parse(&format!(". as {object_pattern} | $x"))
            .expect_err("over-depth object pattern must be a clean parse error");
        assert!(
            err.message.contains("depth limit"),
            "unexpected error: {}",
            err.message
        );

        let array_pattern = format!("{}$x{}", "[".repeat(n), "]".repeat(n));
        let err = parse(&format!(". as {array_pattern} | $x"))
            .expect_err("over-depth array pattern must be a clean parse error");
        assert!(
            err.message.contains("depth limit"),
            "unexpected error: {}",
            err.message
        );
    }

    /// Every prefix-recursive construct is capped, not just one (#1156).
    ///
    /// Before this guard `parse()` aborted the process with SIGABRT --
    /// before any evaluation ran -- on all of these. Each is buildable from
    /// query text alone with no input document, so the crash was fully
    /// within a client's control.
    /// Runs the body on a thread with a stack big enough for
    /// [`MAX_EXPR_DEPTH`] levels. Cargo's harness gives each test 2 MiB,
    /// too small for the heaviest constructs at this limit -- see
    /// [`MAX_EXPR_DEPTH`]'s own note. Pinning the stack here keeps these
    /// tests measuring the guard rather than the harness -- both the
    /// harness's 2 MiB and the CLI's own real evaluation-thread budget
    /// (`EVAL_STACK_SIZE` in `src/bin/succinctly/main.rs`, 2 GiB in debug)
    /// are far from this number either way, so it isn't meant to model
    /// either one, just to comfortably clear a 256-ish-level unoptimized
    /// recursive-descent parse. 32 MiB rather than #1156's original 8 MiB:
    /// an unoptimized ARM64 frame for the same recursive-descent chain
    /// measured larger than x86_64's, and 8 MiB aborted in CI (#798) even
    /// though the identical query was comfortably within budget on x86_64.
    fn with_parser_stack(f: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(f)
            .expect("spawn")
            .join()
            .expect("depth-guarded parse must not abort");
    }

    #[test]
    fn test_expr_depth_limit_returns_parse_error_not_overflow_1156() {
        with_parser_stack(|| {
            let n = MAX_EXPR_DEPTH + 10;
            for (label, src) in [
                ("unary minus", format!("{}5", "-".repeat(n))),
                ("parens", format!("{}5{}", "(".repeat(n), ")".repeat(n))),
                ("try", format!("{}5", "try ".repeat(n))),
                ("array", format!("{}{}", "[".repeat(n), "]".repeat(n))),
                ("object", format!("{}5{}", "{a: ".repeat(n), "}".repeat(n))),
            ] {
                let err = parse(&src).expect_err("over-depth input must be a clean parse error");
                assert!(
                    err.message.contains("depth limit"),
                    "{label}: unexpected error: {}",
                    err.message
                );
            }
        });
    }

    /// The same cap reaches chains built by *iteration*, not just recursion.
    ///
    /// `parse_additive` and friends loop rather than recurse, so
    /// `parse_primary`'s own counter never sees them -- but `1 + 1 + ... + 1`
    /// still builds a chain-length-deep tree. Left unguarded it aborted at
    /// 6206 terms in release and 596 in debug, so a guard that only covered
    /// the recursive constructs would have been trivially bypassable.
    #[test]
    fn test_binary_chain_depth_limit_returns_parse_error_1156() {
        let n = MAX_EXPR_DEPTH + 10;
        for op in ["+", "*", "and", "or", "//"] {
            let src = vec!["1"; n].join(&format!(" {op} "));
            let err =
                parse(&src).expect_err("over-length binary chain must be a clean parse error");
            assert!(
                err.message.contains("depth limit"),
                "{op}: unexpected error: {}",
                err.message
            );
        }
    }

    #[test]
    fn test_repeated_postfix_optional_3273() {
        for (filter, depth) in [
            ("length??", 2),
            ("length???", 3),
            ("(.a)??", 2),
            (".a???", 3),
            ("$__loc__??", 2),
            (".[0]???", 3),
            ("length ? ?", 2),
        ] {
            let mut expr = parse(filter).unwrap_or_else(|err| panic!("{filter}: {err}"));
            let mut actual_depth = 0;
            while let Expr::Optional(inner) = expr {
                actual_depth += 1;
                expr = *inner;
            }
            assert_eq!(actual_depth, depth, "{filter}");
        }

        for filter in ["length??", "(.x)??"] {
            assert!(parse_with_mode(filter, ParserMode::Yq).is_err(), "{filter}");
        }

        with_parser_stack(|| {
            let filter = format!(".{}", "?".repeat(MAX_EXPR_DEPTH + 10));
            let err = parse(&filter).expect_err("deep optional chain must be rejected");
            assert!(err.message.contains("depth limit"), "{err}");
        });
    }

    /// Control: `pipe` and `comma` build a flat `Vec`, not a nested tree, so
    /// they must stay uncapped -- a long pipeline is ordinary jq, and
    /// charging it against a nesting budget would be a real regression.
    #[test]
    fn test_flat_chains_are_not_charged_against_expr_depth_1156() {
        let n = MAX_EXPR_DEPTH * 4;
        parse(&vec![".a"; n].join(" | ")).expect("a long pipeline is not nesting");
        parse(&format!("[{}]", vec!["1"; n].join(", "))).expect("a long comma list is not nesting");
    }

    /// #2283: `parse_func_params`'s own malformed-syntax error, shared by
    /// `parse_def_expr`/`parse_func_def_parts` -- pre-existing behavior
    /// (unchanged by #2283) that had no direct test before the shared
    /// helper's own review surfaced it as untested.
    #[test]
    fn test_func_params_malformed_separator_is_a_parse_error_2283() {
        let err = parse("def f(a b): a; f(1;2)").expect_err("missing separator must error");
        assert!(
            err.message
                .contains("expected ';' or ')' in parameter list"),
            "unexpected error: {}",
            err.message
        );
    }

    /// Control: just under the limit still parses, for the recursive and the
    /// iterative shape alike.
    #[test]
    fn test_expr_depth_just_under_limit_still_parses_1156() {
        with_parser_stack(|| {
            let n = MAX_EXPR_DEPTH - 1;
            parse(&format!("{}5{}", "(".repeat(n), ")".repeat(n)))
                .expect("under-limit parens parse");
            parse(&format!("{}5", "-".repeat(n))).expect("under-limit unary minus parses");
            parse(&vec!["1"; n].join(" + ")).expect("under-limit chain parses");
        });
    }

    /// #3397: a binding is recursion the depth counter does not see (its body
    /// re-enters the ladder from `parse_operand`), so a chain of bindings is
    /// bounded by the stack alone, exactly as it was when `parse_binding` took
    /// them. Chains far past [`MAX_EXPR_DEPTH`] must still parse (jq accepts
    /// a thousand), and bindings nested inside parentheses stay guarded
    /// through the paren's own depth unit.
    #[test]
    fn test_binding_chains_parse_and_nested_bindings_stay_guarded_3397() {
        with_parser_stack(|| {
            parse(&format!("{}5", ". as $a | ".repeat(MAX_EXPR_DEPTH * 2)))
                .expect("chained bindings are not nesting");
            let n = MAX_EXPR_DEPTH + 10;
            let err = parse(&format!("{}5{}", "(1 as $a | ".repeat(n), ")".repeat(n)))
                .expect_err("over-limit parenthesised nesting is a parse error");
            assert!(
                err.message.contains("nesting exceeds depth limit"),
                "unexpected error: {}",
                err.message
            );
        });
    }

    /// #3397 review: a binding taken inside the unary-minus arm or a `catch`
    /// handler runs its body inside that arm's own `parse_primary`, which
    /// used to charge every link of `-T as $v | ...` / `try E catch T as $v
    /// | ...` one depth unit, so a chain jq (and the pre-#3397 parser) accepts
    /// at any length was refused from 256 links, and the nested spellings from
    /// 128. The body is given the unit back, so the chain costs nothing and
    /// the nested form costs what its brackets cost.
    #[test]
    fn test_binding_chains_through_minus_and_catch_are_not_depth_charged_3397() {
        with_parser_stack(|| {
            let links = MAX_EXPR_DEPTH * 2;
            for link in [
                "-1 as $a | ",
                "-. as $a | ",
                "2 * -1 as $a | ",
                "try 1 catch 1 as $a | ",
            ] {
                parse(&format!("{}1", link.repeat(links)))
                    .unwrap_or_else(|e| panic!("`{link}` x{links} is a chain: {}", e.message));
            }
            let n = MAX_EXPR_DEPTH * 3 / 4;
            for (open, close) in [("[-1 as $a | ", "]"), ("(try 1 catch 1 as $a | ", ")")] {
                parse(&format!("{}1{}", open.repeat(n), close.repeat(n)))
                    .unwrap_or_else(|e| panic!("`{open}` x{n}: {}", e.message));
                let over = MAX_EXPR_DEPTH + 10;
                let err = parse(&format!("{}1{}", open.repeat(over), close.repeat(over)))
                    .expect_err("over-limit bracket nesting is still a parse error");
                assert!(
                    err.message.contains("nesting exceeds depth limit"),
                    "unexpected error: {}",
                    err.message
                );
            }
        });
    }

    /// Control: a pattern nested just under the limit still parses fine --
    /// the guard doesn't clip ordinary (if unusually deep) real-world usage.
    #[test]
    fn test_pattern_depth_just_under_limit_still_parses_1240() {
        let n = MAX_PATTERN_DEPTH - 1;
        let object_pattern = format!("{}$x{}", "{a: ".repeat(n), "}".repeat(n));
        assert!(parse(&format!(". as {object_pattern} | $x")).is_ok());
    }

    /// #2872: a pattern with more computed keys than
    /// `MAX_PATTERN_COMPUTED_KEYS` is a clean parse error (every computed key
    /// on a match path is one native frame of the demand-driven matcher);
    /// just under the limit parses, an interpolated key counts as one, a
    /// literal key never counts however wide the pattern, and the count is
    /// per `?//` alternative.
    #[test]
    fn test_pattern_computed_key_limit_returns_parse_error_2872() {
        let keys = |n: usize| {
            (0..n)
                .map(|i| format!("(\"k{i}\"):$v{i}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        let over = keys(MAX_PATTERN_COMPUTED_KEYS + 1);
        let err = parse(&format!(". as {{{over}}} | $v0")).unwrap_err();
        assert!(
            err.message.contains("computed keys"),
            "unexpected error: {}",
            err.message
        );
        let under = keys(MAX_PATTERN_COMPUTED_KEYS);
        assert!(parse(&format!(". as {{{under}}} | $v0")).is_ok());
        // Interpolated keys count; nesting counts; a second alternative
        // starts its own count.
        let interpolated = (0..=MAX_PATTERN_COMPUTED_KEYS)
            .map(|i| format!("\"\\(\"k{i}\")\":$v{i}"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse(&format!(". as {{{interpolated}}} | $v0")).is_err());
        let half = keys(MAX_PATTERN_COMPUTED_KEYS / 2 + 1);
        assert!(parse(&format!(". as {{a:{{{half}}}, b:{{{half}}}}} | $v0")).is_err());
        assert!(parse(&format!(". as {{{half}}} ?// {{{half}}} | $v0")).is_ok());
        // Literal keys are never counted: a pattern far wider than the cap
        // still parses.
        let literal = (0..MAX_PATTERN_COMPUTED_KEYS * 4)
            .map(|i| format!("k{i}:$v{i}"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse(&format!(". as {{{literal}}} | $v0")).is_ok());
    }

    /// `Parser::new` (kept for tests and future use, per its own
    /// `#[allow(dead_code)]`; `parse`/`parse_with_mode` both go through
    /// `Parser::with_mode_and_extensions` instead) initializes
    /// `pattern_depth` to `0` the same as `with_mode_and_extensions`, and a
    /// parser built through it can still parse a pattern -- #1240's new
    /// field didn't leave this alternate constructor broken.
    #[test]
    fn test_parser_new_initializes_pattern_depth_1240() {
        let mut parser = Parser::new(". as {$a} | $a");
        parser.parse_expr().expect("Parser::new must still parse");
    }

    /// #2975: `peek_str` computed its end offset as `self.pos + n`, assuming
    /// every one of the next `n` bytes belongs to a single-byte character --
    /// true for every ASCII operator spelling it's ever compared against,
    /// but not for arbitrary input. A multi-byte character starting right
    /// after a token landed that arithmetic mid-character and panicked on
    /// the slice, rather than reporting the compile error real jq gives
    /// this input (`.a（` -- U+FF08 FULLWIDTH LEFT PARENTHESIS, 3 bytes;
    /// confirmed live against `/usr/bin/jq` 1.7.1 that every row here is a
    /// compile error there too, exit 3). `parse` must return `Err`, never
    /// panic, for any of these. `"-（"` is the bonus case: a *different*
    /// `peek_str` call site (the unary-minus digit lookahead, `.chars()
    /// .nth(1)` rather than an equality check) panicked on this same
    /// arithmetic before the fix and is closed by the identical change,
    /// found during review rather than in the issue's own repro.
    #[test]
    fn test_peek_str_does_not_panic_mid_multi_byte_character_2975() {
        for filter in [
            ".a（",
            ".a（）",
            "1（",
            "1｜（",
            ".a｜＝",
            ".a？（",
            ".a：（",
            "reduce（",
            "-（",
            "[]（",
            "\"x\"（",
        ] {
            assert!(
                parse(filter).is_err(),
                "`{filter}` should be a parse error, not a panic or a successful parse"
            );
        }
    }

    /// `peek_str` directly, isolating the fix from the rest of the parser:
    /// every call site only ever compares the result against a short ASCII
    /// literal, so a multi-byte character inside the requested window must
    /// yield a shorter (but never out-of-bounds or panicking) slice that
    /// simply can't equal that literal.
    #[test]
    fn test_peek_str_rounds_down_to_a_char_boundary_2975() {
        let parser = Parser::new(".a（");
        // `.a` is 2 ASCII bytes; `pos` starts at 0, so advance past them to
        // sit right before the 3-byte '（' the way the real parse does.
        let mut p = parser;
        p.pos = 2;
        assert_eq!(p.peek_str(1), "", "byte 0 of '（' alone is not a full char");
        assert_eq!(p.peek_str(2), "", "byte offset 2 lands mid-character");
        assert_eq!(p.peek_str(3), "（", "the full 3-byte character");
        assert_eq!(
            p.peek_str(10),
            "（",
            "requesting past the end still stops at the real end"
        );
    }

    /// #2984: the shared helper `peek_str` above and `error.rs`'s
    /// `PreviewSink::truncate_to`/`write_str` all reduce to, directly --
    /// the "test that call sites agree" the issue's own CLAUDE.md-cited
    /// precedent (#106) calls for, so a future edit to one caller's
    /// expectations can't silently drift from what the shared function
    /// actually does.
    #[test]
    fn test_floor_char_boundary_2984() {
        let s = "aあb"; // 'a' (1 byte), 'あ' (3 bytes), 'b' (1 byte): boundaries at 0,1,4,5
        assert_eq!(floor_char_boundary(s, 5, 0), 5, "already on a boundary");
        assert_eq!(floor_char_boundary(s, 4, 0), 4, "already on a boundary");
        assert_eq!(
            floor_char_boundary(s, 3, 0),
            1,
            "mid-character, rounds down past it"
        );
        assert_eq!(
            floor_char_boundary(s, 2, 0),
            1,
            "mid-character, rounds down past it"
        );
        assert_eq!(floor_char_boundary(s, 1, 0), 1, "already on a boundary");
        assert_eq!(floor_char_boundary(s, 0, 0), 0, "already on a boundary");
        // `floor` must itself be a char boundary of `s` (the function's own
        // precondition, enforced by a `debug_assert!`) -- given that, the
        // descent can never need to go below it anyway: the only boundary
        // inside a multi-byte character's own byte span is its start, so a
        // `floor` at or below that start changes nothing about which
        // boundary is found. `peek_str`'s own `self.pos` is exactly this
        // kind of already-guaranteed boundary, passed through for the
        // loop's own bound rather than to change its answer.
        assert_eq!(
            floor_char_boundary(s, 3, 1),
            1,
            "floor=1 is itself a boundary here, so it agrees with the floor=0 case"
        );
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "is not a char boundary")]
    fn test_floor_char_boundary_rejects_a_non_boundary_floor_2984() {
        // Code review on #2984: a `floor` that isn't itself a char boundary
        // of `s` would make the loop stop early at a non-boundary index,
        // silently producing an invalid slice point. Every current call
        // site's `floor` is `0` or a parser cursor position, both boundaries
        // by construction, so this can't happen in practice today -- pins
        // the guard directly rather than needing a real repro.
        let _ = floor_char_boundary("あ", 2, 1);
    }

    /// #3316: `@fmt "lit\(E)lit"` desugars to the plain interpolation with
    /// each `\(E)` rewritten to `E | @fmt`, jq's own `gen_format(E, fmt)`
    /// rule. A literal with no interpolation returns unchanged (the format
    /// never runs), and the whole thing is a Term like any other
    /// format/string primary.
    #[test]
    fn test_format_prefixed_string_desugars_3316() {
        // `\(E)`'s inner expression parses the same whether it sits inside
        // a format-prefixed string or stands alone -- reuse that instead of
        // hand-constructing a `NumberLiteral`/`Slice` shape this test
        // doesn't otherwise need to know.
        let one = parse("1").unwrap();
        let x = parse(r#""x""#).unwrap();
        let y = parse(r#""y""#).unwrap();

        assert_eq!(
            parse(r#"@base64 "v=\(1)""#).unwrap(),
            Expr::StringInterpolation(vec![
                StringPart::Literal("v=".into()),
                StringPart::Expr(Box::new(Expr::Pipe(
                    vec![one, Expr::Format(FormatType::Base64),].into()
                ))),
            ])
        );

        // No interpolation: a plain literal, format never applied.
        assert_eq!(
            parse(r#"@base64 "abc""#).unwrap(),
            Expr::Literal(Literal::String("abc".into()))
        );

        // Multiple `\(...)` slots each get their own format wrap.
        assert_eq!(
            parse(r#"@base64 "a\("x")b\("y")c""#).unwrap(),
            Expr::StringInterpolation(vec![
                StringPart::Literal("a".into()),
                StringPart::Expr(Box::new(Expr::Pipe(
                    vec![x, Expr::Format(FormatType::Base64),].into()
                ))),
                StringPart::Literal("b".into()),
                StringPart::Expr(Box::new(Expr::Pipe(
                    vec![y, Expr::Format(FormatType::Base64),].into()
                ))),
                StringPart::Literal("c".into()),
            ])
        );

        // No space between the format name and the string is also valid
        // (`@base64"x"`, confirmed live against jq 1.7.1).
        assert!(parse(r#"@base64"x""#).is_ok());

        // A Term: `as $v` binds the whole formatted-string expression.
        assert!(parse(r#"@base64 "v=\(1)" as $v | $v"#).is_ok());

        // Postfix applies to the result exactly the way it would to a
        // plain string -- compared against that known-working baseline
        // rather than a hand-guessed `Slice` shape.
        assert_eq!(
            parse(r#"@base64 "v"[0:1]"#).unwrap(),
            parse(r#""v"[0:1]"#).unwrap()
        );
    }

    /// #3369: when the interpolation slot's own expr is already a
    /// multi-stage `Pipe` (`\(key|tostring)`), the format desugar appends
    /// to that *same* flat `Vec` instead of nesting a fresh `Pipe` around
    /// it -- `eval_path_context_pipe_owned` (#3362/#3373) only recognizes
    /// `key`/`parent`/`parent(n)` as its own pipe's first element, so a
    /// nested shape hid it one level too deep and silently dropped the
    /// write instead of raising, unlike the bare (non-`Pipe`) slot case
    /// just above, which was already flat and already correct.
    #[test]
    fn test_format_prefixed_string_flattens_pipe_slot_3369() {
        let key = Expr::Builtin(Builtin::Key);
        let tostring = Expr::Builtin(Builtin::ToString);

        assert_eq!(
            parse(r#"@base64 "\(key|tostring)""#).unwrap(),
            Expr::StringInterpolation(vec![StringPart::Expr(Box::new(Expr::Pipe(
                vec![
                    key.clone(),
                    tostring.clone(),
                    Expr::Format(FormatType::Base64),
                ]
                .into()
            )))])
        );

        // A non-`Pipe` slot still gets the pre-existing 2-element wrap.
        assert_eq!(
            parse(r#"@base64 "\(key)""#).unwrap(),
            Expr::StringInterpolation(vec![StringPart::Expr(Box::new(Expr::Pipe(
                vec![key, Expr::Format(FormatType::Base64),].into()
            )))])
        );

        // A longer chain flattens all the way, not just the first two.
        assert_eq!(
            parse(r#"@base64 "\(key|tostring|length)""#).unwrap(),
            Expr::StringInterpolation(vec![StringPart::Expr(Box::new(Expr::Pipe(
                vec![
                    Expr::Builtin(Builtin::Key),
                    tostring,
                    Expr::Builtin(Builtin::Length),
                    Expr::Format(FormatType::Base64),
                ]
                .into()
            )))])
        );
    }

    /// yq's lexer rejects a format followed by a string outright, and this
    /// issue leaves that unchanged -- only jq mode desugars.
    #[test]
    fn test_format_prefixed_string_still_rejected_in_yq_mode_3316() {
        assert!(parse_with_mode(r#"@base64 "v=\(1)""#, ParserMode::Yq).is_err());
        assert!(parse_with_mode(r#"@base64"x""#, ParserMode::Yq).is_err());
    }

    /// #7456: a format-prefixed string is a step after `.`, an object-pattern key and an import
    /// path, desugaring to the same tree as the string with each interpolation formatted: a literal
    /// is the field it names, an interpolation the computed key `."...\(E | @fmt)..."` reads.
    #[test]
    fn format_prefixed_string_is_a_path_step_pattern_key_and_import_path_7456() {
        let jq = |source: &str| parse_with_mode(source, ParserMode::Jq).unwrap();
        for (formatted, plain) in [
            (r#".@base64 "x""#, ".x"),
            (r#". @base64 "x""#, ".x"),
            (r#".@foo "x"?"#, ".x?"),
            (r#".a.@text "b".c"#, ".a.b.c"),
            (r#".a . @json "b""#, ".a.b"),
            (r#"$__loc__.@text "file""#, "$__loc__.file"),
            (r#".@base64 "\(1)""#, r#"."\(1 | @base64)""#),
            (r#".a.@json "k\(.n)"?"#, r#".a."k\(.n | @json)"?"#),
            (r#". as {@base64 "c": $c} | $c"#, r#". as {"c": $c} | $c"#),
            (
                r#". as {@uri "\(.k)": $c} | $c"#,
                r#". as {"\(.k | @uri)": $c} | $c"#,
            ),
        ] {
            assert_eq!(jq(formatted), jq(plain), "{formatted}");
        }
        let program = |source: &str| parse_program_with_mode(source, ParserMode::Jq).unwrap();
        assert_eq!(
            program(r#"import @text "m" as m; m::f"#),
            program(r#"import "m" as m; m::f"#)
        );
        assert_eq!(
            program(r#"include @base64 "m"; f"#),
            program(r#"include "m"; f"#)
        );
        // No string after the format: jq's `expecting QQSTRING_START`.
        for source in [
            ".@base64",
            ".@base64 1",
            "{@base64}",
            ". as {@base64: $c} | $c",
        ] {
            assert!(parse_with_mode(source, ParserMode::Jq).is_err(), "{source}");
        }
        // yq's lexer has no format-prefixed string anywhere, and `.@base64` is the key `@base64`.
        for source in [r#".@base64 "x""#, r#".a.@text "b""#] {
            assert!(parse_with_mode(source, ParserMode::Yq).is_err(), "{source}");
        }
        assert_eq!(
            parse_with_mode(".@base64", ParserMode::Yq).unwrap(),
            Expr::Field("@base64".into())
        );
    }

    /// #3357: jq's own grammar accepts any `@name` token at parse time and
    /// defers the "is this a real format" check to when the format is
    /// actually applied, so an unrecognized `@foo` compiles in jq mode --
    /// unlike yq, whose lexer rejects it outright, which stays a parse
    /// error here too.
    #[test]
    fn test_unknown_format_defers_to_runtime_in_jq_mode_3357() {
        assert_eq!(
            parse("@foo").unwrap(),
            Expr::Format(FormatType::Unknown("foo".into()))
        );

        // Format-prefixed string interpolation (#3316) composes with this:
        // the desugar wraps the unknown format the same way as any other.
        assert_eq!(
            parse(r#"@foo "v=\(1)""#).unwrap(),
            Expr::StringInterpolation(vec![
                StringPart::Literal("v=".into()),
                StringPart::Expr(Box::new(Expr::Pipe(
                    vec![
                        parse("1").unwrap(),
                        Expr::Format(FormatType::Unknown("foo".into())),
                    ]
                    .into()
                ))),
            ])
        );

        // A no-interpolation literal never applies the format at all
        // (#3316's own rule), so an unknown name doesn't even matter here.
        assert_eq!(
            parse(r#"@foo "v""#).unwrap(),
            Expr::Literal(Literal::String("v".into()))
        );

        assert!(parse_with_mode("@foo", ParserMode::Yq).is_err());
    }

    /// #3357 review: the format-name scanner has no leading-character
    /// restriction and accepts digits/underscores anywhere, matching jq
    /// 1.7.1's own permissive format token exactly (`@1foo`, `@foo_bar`,
    /// `@_foo`, `@_` all defer to runtime there, confirmed live) -- and a
    /// bare `@` with nothing after it stays a compile-time error in both
    /// tools (jq: `unexpected INVALID_CHARACTER`; exit 3 either way), since
    /// there's no name to defer a judgement on at all.
    #[test]
    fn test_unknown_format_name_grammar_matches_jq_3357() {
        for name in ["foo_bar", "_foo", "1foo", "foo123", "Foo", "_"] {
            assert_eq!(
                parse(&format!("@{name}")).unwrap(),
                Expr::Format(FormatType::Unknown(name.into())),
                "@{name}"
            );
        }

        assert!(parse("@").is_err());
        assert!(parse_with_mode("@", ParserMode::Yq).is_err());
    }

    #[test]
    fn test_question_alternative_token_only_in_patterns_3277() {
        for filter in [
            ".a ?// 1",
            ".a?//1",
            "(.a)?//1",
            ".[0]?//1",
            r#"."a"?//1"#,
            "path(.a?//1)",
            "[.a?//1]",
            ".a?//=1",
            ".a??//1",
            ".a ??// 1",
        ] {
            assert!(parse(filter).is_err(), "jq accepted {filter}");
        }
        for filter in [
            ".a? // 1",
            "[.[] as [$a] ?// $a | $a]",
            ". as $x?//$y | $x",
            "1 as $x ?// $y | 2",
            "reduce . as $x ?// [$x] (0; 1)",
        ] {
            assert!(parse(filter).is_ok(), "jq rejected {filter}");
        }
        // yq's distinct `?//` spellings are pinned below in #3370's test.
    }

    #[test]
    fn test_try_body_generic_question_closes_catch_3277() {
        for filter in [
            "try (.a)? catch .",
            "try length? catch .",
            "try $__loc__? catch .",
            r#"try error("x")? catch ."#,
            "try .a? ? catch .",
            "try .a?? catch .",
            "try .[]?? catch .",
            r#"try "\(1)"? catch ."#,
            "try .. ? catch .",
            "try (try .a)? catch .",
            "try try length? catch .",
        ] {
            assert!(parse(filter).is_err(), "jq accepted {filter}");
        }
        for filter in [
            "try .a? catch .",
            "try .[0]? catch .",
            "try .[]? catch .",
            r#"try ."a"? catch ."#,
            "try .a?[0] catch .",
            "try .a[]? catch .",
            "try .a.b? catch .",
            "try (.a?) catch .",
            "try (.a)? | 1",
            "try -length? catch .",
            "try -(.a)? catch .",
            "try label $f | length? catch .",
            "try def f: 1; f? catch .",
            "try try .a? catch .",
            "try if true then 1 else 2 end catch .",
        ] {
            assert!(parse(filter).is_ok(), "jq rejected {filter}");
        }
    }

    #[test]
    fn test_try_body_as_binding_and_catch_3371() {
        for filter in [
            "try .a as $x | length? catch .",
            "try .a as $x | .b as $y | ($x+$y) catch .",
            r#"try .a as $x | $x, 99 catch "c""#,
            r#"try .a as $x | (1/0)? catch "c""#,
            r#"try .a? as $x | $x catch "c""#,
            r#"try .a as $x | $x catch "e" | . + 1"#,
            r#"try (1/0) as $x | $x catch "caught""#,
        ] {
            assert!(parse(filter).is_ok(), "jq rejected {filter}");
        }
        // A bare `|`/`,` still never belongs to try's own un-parenthesized
        // body (unlike `as`, neither is a Term-level production in jq's
        // grammar) -- unchanged by this fix, confirmed still rejected.
        for filter in [
            "try .a | .+1 catch .",
            r#"try 5, 6 catch "caught""#,
            r#"try error("x")? as $z | $z catch "c""#,
            r#"try .a as $x | error("x")? as $y | $y catch "c""#,
        ] {
            assert!(parse(filter).is_err(), "jq accepted {filter}");
        }
    }

    /// Pinned yq v4.53.3 treats all but the final adjacent `?` as part
    /// of an unquoted field name; jq retains its repeated optional grammar.
    #[test]
    fn test_yq_question_marks_in_unquoted_field_names_3356() {
        for (filter, name) in [
            (".x??", "x?"),
            (".x???", "x??"),
            (".x????", "x???"),
            (".x?y?", "x?y"),
            (".x?y??", "x?y?"),
            (".x?y-z?", "x?y-z"),
            (".x?-y?", "x?-y"),
            (".x?--y?", "x?--y"),
            (".x?-?", "x?-"),
            (".a.x??", "x?"),
        ] {
            let expr = parse_with_mode(filter, ParserMode::Yq).unwrap();
            let expected = Expr::Optional(Box::new(yq_field(name)));
            if filter.starts_with(".a.") {
                assert_eq!(
                    expr,
                    Expr::Pipe(vec![Expr::Field("a".into()), expected].into()),
                    "{filter}"
                );
            } else {
                assert_eq!(expr, expected, "{filter}");
            }
        }
        assert_eq!(
            parse_with_mode(".x?y", ParserMode::Yq).unwrap(),
            yq_field("x?y")
        );
        assert_eq!(
            parse_with_mode(".x?1", ParserMode::Yq).unwrap(),
            yq_field("x?1")
        );
        assert_eq!(
            parse(".x??").unwrap(),
            Expr::Optional(Box::new(Expr::Optional(Box::new(Expr::Field("x".into())))))
        );
    }

    #[test]
    fn test_yq_adjacent_question_slashes_are_field_names_3370() {
        for (filter, name) in [
            (".x?//1", "x?//1"),
            (".x??//1", "x??//1"),
            (".x?//true", "x?//true"),
            (".x//1", "x//1"),
        ] {
            assert_eq!(
                parse_with_mode(filter, ParserMode::Yq).unwrap(),
                yq_field(name),
                "{filter}"
            );
        }
        assert_eq!(
            parse_with_mode(".x?//1?", ParserMode::Yq).unwrap(),
            Expr::Optional(Box::new(yq_field("x?//1")))
        );
        for filter in [
            ".x ?// 1",
            ".x ??// 1",
            ".x ?",
            ".x\n?",
            ".a.x ?// 1",
            ".[0] ?",
            ".[\"x\"] ?",
            ".[0]\t?",
            ".a[0] ?",
        ] {
            assert!(
                parse_with_mode(filter, ParserMode::Yq).is_err(),
                "yq accepted {filter}"
            );
        }
        for filter in [".[0]?", ".[\"x\"]?", ".a[0]?"] {
            assert!(
                parse_with_mode(filter, ParserMode::Yq).is_ok(),
                "yq rejected {filter}"
            );
        }
        assert!(parse(".x?//1").is_err());
    }

    /// Real yq keeps a tab, carriage return, or nonbreaking space (U+00A0)
    /// that follows the field stem as part of the unquoted field name
    /// itself -- confirmed live against yq v4.53.3: `.x<TAB>?` on
    /// `{"x\t":7}` prints `7`, not `null`. Unlike a literal space or
    /// newline (#3370, still rejected below, unchanged), these three bytes
    /// are never lexer separators in real yq's grammar.
    #[test]
    fn test_yq_field_name_keeps_tab_cr_nbsp_3377() {
        for (filter, name) in [
            (".x\t?", "x\t"),
            (".x\t", "x\t"),
            (".x\t\t?", "x\t\t"),
            (".x\r?", "x\r"),
            (".x\u{a0}?", "x\u{a0}"),
            (".a.x\t?", "x\t"),
        ] {
            let expr = parse_with_mode(filter, ParserMode::Yq).unwrap();
            if filter.ends_with('?') {
                let expected = Expr::Optional(Box::new(yq_field(name)));
                if filter.starts_with(".a.") {
                    assert_eq!(
                        expr,
                        Expr::Pipe(vec![Expr::Field("a".into()), expected].into()),
                        "{filter:?}"
                    );
                } else {
                    assert_eq!(expr, expected, "{filter:?}");
                }
            } else {
                assert_eq!(expr, yq_field(name), "{filter:?}");
            }
        }
        // Unchanged from #3370: a literal space or newline still separates
        // the field from a trailing `?` rather than joining it.
        for filter in [".x ?", ".x\n?"] {
            assert!(
                parse_with_mode(filter, ParserMode::Yq).is_err(),
                "yq accepted {filter:?}"
            );
        }
    }

    #[test]
    fn test_yq_rejects_generic_postfix_optional_3378() {
        for filter in [
            "(.x)?",
            "(.x)?//1",
            "length?",
            "1?",
            "true?",
            "select(false)?",
            "$x?",
            "(.?)?",
            ". ?",
            ".a. ?",
            ".a.\n?",
        ] {
            assert!(
                parse_with_mode(filter, ParserMode::Yq).is_err(),
                "yq accepted {filter}"
            );
        }

        assert_eq!(
            parse_with_mode(".?", ParserMode::Yq).unwrap(),
            Expr::Optional(Box::new(Expr::Field(String::new())))
        );
        assert_eq!(
            parse_with_mode(".??", ParserMode::Yq).unwrap(),
            Expr::Optional(Box::new(yq_field("?")))
        );
        for filter in [".x?", ".[0]?", ".\"x\"?", ".a.?"] {
            assert!(
                parse_with_mode(filter, ParserMode::Yq).is_ok(),
                "yq rejected {filter}"
            );
        }
        assert!(parse("(.x)?").is_ok());
        assert!(parse("length?").is_ok());
        assert!(parse_with_mode_and_extensions("(.x)?", ParserMode::Yq, true).is_ok());
        assert!(parse_with_mode_and_extensions("length?", ParserMode::Yq, true).is_ok());
        assert!(parse_with_mode_and_extensions(".x ?", ParserMode::Yq, true).is_ok());
        assert!(parse_with_mode_and_extensions(".[0] ?", ParserMode::Yq, true).is_ok());
        assert!(parse_with_mode_and_extensions(".a.x ?", ParserMode::Yq, true).is_ok());
    }

    /// #1887: every keyword the parser matches is classified for the `--jq-extensions` gate,
    /// and the classification is checked against the parser's actual behaviour.
    ///
    /// The gate (`reject_unless_jq_extensions`) is called by hand at each parse site, and a
    /// jq-only name whose call was forgotten shipped ungated four times (#1650, #1714, #1837,
    /// #1882). This test makes the next one fail CI: a keyword the parser starts matching has to
    /// be added to one of the tables below (and so be looked up against the pinned `yq`, whose
    /// lexer rejects the jq-only names with `invalid input text`), and a table entry that no
    /// longer describes the parser fails too. The classification was captured by running every
    /// keyword through `yq` v4.52/4.53 and through `succinctly yq` without `--jq-extensions`.
    #[test]
    fn every_parsed_keyword_is_classified_for_the_jq_extensions_gate_1887() {
        const GATE_MESSAGE: &str = "is not part of yq's syntax";

        /// yq's lexer rejects the name; `succinctly yq` refuses it without `--jq-extensions`.
        const GATED: &[&str] = &[
            "IN",
            "INDEX",
            "JOIN",
            "abs",
            "acos",
            "acosh",
            "add",
            "arrays",
            "ascii_downcase",
            "ascii_upcase",
            "asin",
            "asinh",
            "atan",
            "atan2",
            "atanh",
            "booleans",
            "break",
            "bsearch",
            "builtins",
            "ceil",
            "combinations",
            "cos",
            "cosh",
            "debug",
            "def",
            "empty",
            "endswith",
            "exp",
            "exp10",
            "exp2",
            "fabs",
            "finites",
            "floor",
            "foreach",
            "format",
            "fromdate",
            "fromdateiso8601",
            "fromjsonstream",
            "fromstream",
            "getpath",
            "gmtime",
            "gsub",
            "halt",
            "halt_error",
            "if",
            "implode",
            "import",
            "in",
            "include",
            "index",
            "indices",
            "infinite",
            "inside",
            "isarray",
            "isboolean",
            "isempty",
            "isfinite",
            "isinfinite",
            "isnan",
            "isnormal",
            "isnull",
            "isnumber",
            "isobject",
            "isstring",
            "isvalid",
            "iterables",
            "keys_unsorted",
            "label",
            "last",
            "leaf_paths",
            "limit",
            "localtime",
            "log",
            "log10",
            "log2",
            "ltrim",
            "ltrimstr",
            "max_by",
            "min_by",
            "mktime",
            "module",
            "modulemeta",
            "nan",
            "normals",
            "nth",
            "nulls",
            "numbers",
            "objects",
            "paths",
            "pow",
            "range",
            "recurse",
            "recurse_down",
            "reduce",
            "repeat",
            "rindex",
            "round",
            "rtrim",
            "rtrimstr",
            "scalars",
            "scan",
            "sin",
            "sinh",
            "skip",
            "splits",
            "sqrt",
            "startswith",
            "stderr",
            "strflocaltime",
            "strftime",
            "strings",
            "strptime",
            "tan",
            "tanh",
            "toboolean",
            "todate",
            "todateiso8601",
            "tojsonstream",
            "tostream",
            "transpose",
            "trunc",
            "truncate_stream",
            "try",
            "until",
            "utf8bytelength",
            "values",
            "walk",
            "while",
        ];
        /// yq has the name, but not this call form (`all(f)`, `any(f)`, `path(f)`, a bare `env`); the
        /// form is gated.
        const GATED_BY_CALL_FORM: &[&str] = &["all", "any", "env", "path"];
        /// Words that only continue a gated opener (`if` ... `then` ... `end`, `try` ... `catch`): each is
        /// listed with the opener that has to refuse first, since the word cannot start a filter of its own.
        const GATED_WITH_OPENER: &[(&str, &str, &str)] = &[
            ("catch", "try", "try . catch ."),
            ("elif", "if", "if . then . elif . then . end"),
            ("else", "if", "if . then . else . end"),
            ("end", "if", "if . then . end"),
            ("then", "if", "if . then . end"),
        ];
        /// yq accepts the name (a yq builtin, an operator word or core syntax).
        const YQ_NATIVE: &[&str] = &[
            "alias",
            "all_c",
            "anchor",
            "and",
            "any_c",
            "array_to_map",
            "as",
            "capture",
            "collect",
            "column",
            "contains",
            "del",
            "delpaths",
            "di",
            "document_index",
            "downcase",
            "envsubst",
            "error",
            "eval",
            "explode",
            "false",
            "fi",
            "fileIndex",
            "file_index",
            "filename",
            "filter",
            "first",
            "flatten",
            "foot_comment",
            "format_datetime",
            "from_csv",
            "from_entries",
            "from_json",
            "from_props",
            "from_tsv",
            "from_unix",
            "from_xml",
            "from_yaml",
            "fromjson",
            "fromyaml",
            "group_by",
            "has",
            "head_comment",
            "is_key",
            "ireduce",
            "join",
            "key",
            "keys",
            "kind",
            "length",
            "line",
            "line_comment",
            "load",
            "load_base64",
            "load_props",
            "load_str",
            "load_xml",
            "map",
            "map_values",
            "match",
            "max",
            "min",
            "not",
            "now",
            "null",
            "omit",
            "or",
            "parent",
            "parents",
            "pick",
            "pivot",
            "reverse",
            "root",
            "select",
            "setpath",
            "shuffle",
            "sort",
            "sortKeys",
            "sort_by",
            "sort_keys",
            "split",
            "split_doc",
            "strenv",
            "style",
            "sub",
            "system",
            "tag",
            "test",
            "to_csv",
            "to_entries",
            "to_json",
            "to_number",
            "to_props",
            "to_string",
            "to_tsv",
            "to_unix",
            "to_xml",
            "to_yaml",
            "tojson",
            "tonumber",
            "tostring",
            "toyaml",
            "trim",
            "true",
            "type",
            "tz",
            "unique",
            "unique_by",
            "upcase",
            "with",
            "with_dtf",
            "with_entries",
        ];
        /// yq's lexer rejects the name and `succinctly yq` accepts or refuses it on purpose: position navigation is a documented succinctly extension, and the `input` family has its own unconditional refusal (#1507).
        const BY_DESIGN: &[&str] = &[
            "at_offset",
            "at_position",
            "input",
            "inputs",
            "input_line_number",
        ];

        let source = include_str!("parser.rs");
        let production = &source[..source.rfind("#[cfg(test)]").unwrap()];
        let mut scanned = std::collections::BTreeSet::new();
        for call in ["matches_keyword(\"", "consume_keyword(\""] {
            for part in production.split(call).skip(1) {
                let name = part.split('"').next().unwrap();
                if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    scanned.insert(name.to_string());
                }
            }
        }
        let with_opener: Vec<&str> = GATED_WITH_OPENER.iter().map(|(name, _, _)| *name).collect();
        let tables: [(&str, &[&str]); 5] = [
            ("GATED", GATED),
            ("GATED_BY_CALL_FORM", GATED_BY_CALL_FORM),
            ("GATED_WITH_OPENER", &with_opener),
            ("YQ_NATIVE", YQ_NATIVE),
            ("BY_DESIGN", BY_DESIGN),
        ];
        let mut classified = std::collections::BTreeMap::new();
        for (table, names) in tables {
            for name in names {
                assert!(
                    classified.insert(*name, table).is_none(),
                    "`{name}` is in two tables"
                );
            }
        }
        for name in &scanned {
            assert!(
                classified.contains_key(name.as_str()),
                "the parser matches the keyword `{name}`, which is in no table: check it against \
                 the pinned yq (`yq '{name}(.)'` -> `lexer: invalid input text` means jq-only, so \
                 call `reject_unless_jq_extensions` and add it to GATED) and classify it"
            );
        }
        for name in classified.keys() {
            assert!(
                scanned.contains(*name),
                "`{name}` is in a table but the parser no longer matches it"
            );
        }

        // The tables describe the parser: a name is gated when any call form of it is refused.
        let is_gated = |name: &str| {
            [
                name.to_string(),
                format!("{name}(.)"),
                format!("{name}(.; .)"),
                format!("{name}(.; .; .)"),
                format!("{name} $x"),
                format!("{name} \"m\"; ."),
                format!("{name} {{}}; ."),
                format!("{name} \"m\" as m; ."),
                format!("{name} \"m\""),
            ]
            .iter()
            .any(|probe| {
                parse_program_with_mode_and_extensions(probe, ParserMode::Yq, false)
                    .is_err_and(|e| e.to_string().contains(GATE_MESSAGE))
            })
        };
        for (table, names) in tables {
            let expect_gated = matches!(table, "GATED" | "GATED_BY_CALL_FORM");
            if table == "GATED_WITH_OPENER" {
                continue;
            }
            for name in names {
                assert_eq!(
                    is_gated(name),
                    expect_gated,
                    "`{name}` is in {table}, but the parser {} it",
                    if expect_gated {
                        "does not gate"
                    } else {
                        "gates"
                    }
                );
            }
        }

        // `def` is gated at two sites: the program's leading definitions and a `def` inside an
        // expression. The probes above only start with one, so pin the nested one on its own.
        for program in [". | def f: .; f", "(def f: .; f)"] {
            assert!(
                parse_program_with_mode_and_extensions(program, ParserMode::Yq, false)
                    .is_err_and(|e| e.to_string().contains(GATE_MESSAGE)),
                "`{program}` is not refused without --jq-extensions"
            );
            assert!(
                parse_program_with_mode_and_extensions(program, ParserMode::Yq, true).is_ok(),
                "`{program}` does not parse with --jq-extensions"
            );
        }
        // #8472: inside a yq interpolation slot the gate refusal is deferred into the slot's
        // `Expr::Error` so it raises only when the string is evaluated (yq lexes slots lazily).
        let deferred =
            parse_program_with_mode_and_extensions("\"\\(def f: 1; f)\"", ParserMode::Yq, false)
                .expect("yq interpolation slot defers gate refusal to evaluation");
        match deferred.expr {
            Expr::StringInterpolation(parts) => match parts.as_slice() {
                [StringPart::Expr(inner)] => match inner.as_ref() {
                    Expr::Error(Some(msg)) => match msg.as_ref() {
                        Expr::Literal(Literal::String(s)) => assert!(
                            s.contains(GATE_MESSAGE),
                            "deferred slot error did not carry gate message: {s:?}"
                        ),
                        other => panic!("expected literal gate message, got {other:?}"),
                    },
                    other => panic!("expected deferred Expr::Error, got {other:?}"),
                },
                other => panic!("expected single deferred slot, got {other:?}"),
            },
            other => panic!("expected StringInterpolation, got {other:?}"),
        }
        assert!(
            parse_program_with_mode_and_extensions("\"\\(def f: 1; f)\"", ParserMode::Yq, true)
                .is_ok(),
            "`\"\\(def f: 1; f)\"` does not parse with --jq-extensions"
        );

        // A continuation word is reachable only through its opener, so the opener has to be gated
        // (and the full form has to parse once the flag is on, or the word is dead surface).
        for (word, opener, program) in GATED_WITH_OPENER {
            assert!(
                GATED.contains(opener),
                "`{word}` continues `{opener}`, which is not in GATED"
            );
            assert!(
                parse_program_with_mode_and_extensions(program, ParserMode::Yq, false)
                    .is_err_and(|e| e.to_string().contains(GATE_MESSAGE)),
                "`{program}` (the `{word}` form) is not refused without --jq-extensions"
            );
            assert!(
                parse_program_with_mode_and_extensions(program, ParserMode::Yq, true).is_ok(),
                "`{program}` (the `{word}` form) does not parse with --jq-extensions"
            );
        }
    }

    /// #7676: the `_nwise` template binds `$n` with `as`, whose body the parser refuses at the
    /// native-stack floor (#7475). A program that reaches the floor in its own parse reaches the
    /// template there, and its refusal was a panic (`expect`), not the program's refusal: it is
    /// parsed with the floor lifted. A program with nothing the floor checks before `_nwise`
    /// stands for that one here, with no stack left.
    #[cfg(feature = "std")]
    #[test]
    fn the_nwise_template_parses_at_the_native_stack_floor_7676() {
        for src in ["[1,2,3] | _nwise(2)", "[1,2,3] | _nwise(.; 2)"] {
            let at_floor = crate::jq::with_stack_budget(0, || parse(src));
            assert_eq!(at_floor, parse(src), "{src}");
        }
        // The program's own binding is still refused there.
        let refused = crate::jq::with_stack_budget(0, || parse("1 as $x | [1,2,3] | _nwise(2)"));
        assert_eq!(
            refused.map_err(|e| e.message),
            Err(String::from("memory exhausted"))
        );
    }

    /// #6684: `_nwise(n)` and `_nwise(a; n)` are expanded to jq's definitions at the call site, in
    /// jq mode; any other arity, yq mode and a program that defines `_nwise` itself keep a plain
    /// call (jq's own "not defined", yq's refusal, and the program's own def).
    #[test]
    fn nwise_expands_in_jq_mode_unless_the_program_defines_it_6684() {
        use super::super::walk::any_subexpr;
        let calls_nwise = |e: &Expr| {
            any_subexpr(
                e,
                &mut |x| matches!(x, Expr::FuncCall { name, .. } if name == "_nwise"),
            )
        };
        for src in [
            "[1,2,3] | _nwise(2)",
            "[1,2,3] | _nwise(.; 2)",
            "[1] | _nwise(1, 2)",
        ] {
            let expr = parse(src).unwrap();
            assert!(!calls_nwise(&expr), "{src}: expanded");
        }
        for src in [
            "_nwise",
            "_nwise(1; 2; 3)",
            "def _nwise($n): $n; _nwise(1)",
            "def _nwise(a; $n): a; _nwise(1; 2)",
        ] {
            let expr = parse(src).unwrap();
            assert!(calls_nwise(&expr), "{src}: kept");
        }
        let yq = parse_with_mode("_nwise(2)", ParserMode::Yq);
        assert!(
            yq.map_or(true, |e| calls_nwise(&e)),
            "yq mode: refused or kept"
        );
        // The argument is the call's own expression, evaluated outside the template: the
        // expansion holds it once, where jq binds `$n` to it.
        let expr = parse("_nwise($x)").unwrap();
        assert_eq!(
            format!("{expr:?}").matches("Var(\"x\")").count(),
            1,
            "{expr:?}"
        );
    }

    /// #5590: a def name, a call and a prescan agree that `a::b` is one name, in jq mode only.
    #[test]
    fn a_qualified_name_is_one_identifier_in_jq_mode_5590() {
        let names = collect_def_names("def length::x: 5; def a::b::c(p::q): 1; def d: 2;");
        assert!(names.contains("length::x") && names.contains("a::b::c") && names.contains("d"));
        assert!(
            !names.contains("length") && !names.contains("a") && !names.contains("a::b"),
            "{names:?}"
        );
        // A trailing `::` that is not followed by a name ends the identifier before it.
        assert!(collect_def_names("def a:: 1;").contains("a"));
        for program in ["def a::b: 1; a::b", "def a::b::c(x): x; a::b::c(1)"] {
            assert!(parse_program(program).is_ok(), "{program}");
        }
        for program in ["def a::: 1; 1", "def a:: 1; 1", "a::b::"] {
            assert!(parse_program(program).is_err(), "{program}");
        }
    }

    /// #5600: an unquoted object key, a destructuring key and a closure parameter read `a::b` as
    /// one name in jq mode (the `::` takes no whitespace and needs a name after it).
    #[test]
    fn a_qualified_name_is_an_object_key_and_a_parameter_in_jq_mode_5600() {
        for program in [
            "{a::b: 1}",
            "{a::b}",
            "{a::b::c: 1}",
            ". as {a::b: $x} | $x",
            "def f(a::b): a::b; f(1)",
            "def f($a::b): $a::b; f(1)",
            "label $a::b | break $a::b",
        ] {
            assert!(parse_program(program).is_ok(), "{program}");
        }
        for program in [
            "{a::: 1}",
            "{a::1: 1}",
            "{a ::b: 1}",
            "def f(a:: b): 1; f(1)",
        ] {
            assert!(parse_program(program).is_err(), "{program}");
        }
        match parse_program("{a::b: 1}").map(|p| p.expr) {
            Ok(Expr::Object(entries)) => {
                assert!(matches!(&entries[..], [e] if e.key == ObjectKey::Literal("a::b".into())));
            }
            other => panic!("parsed to {other:?}"),
        }
    }

    /// #5590: a surrogate pair is one character, a lone low surrogate is U+FFFD and a high
    /// surrogate with no low half is an error, whichever of the two literal paths reads it.
    #[test]
    fn a_surrogate_pair_escape_in_a_literal_is_one_character_5590() {
        let lit = |escapes: &str| {
            let program = format!("\"{escapes}\"");
            match parse_program(&program).map(|p| p.expr) {
                Ok(Expr::Literal(Literal::String(s))) => Some(s.into_string()),
                other => panic!("`{program}` parsed to {other:?}"),
            }
        };
        assert_eq!(lit("\\ud83d\\ude00").as_deref(), Some("😀"));
        assert_eq!(lit("a\\ude00b").as_deref(), Some("a\u{fffd}b"));
        for bad in [
            "\\ud83d",
            "\\ud83dx",
            "\\ud83d\\u0041",
            "\\ud83d\\ud83d\\ude00",
        ] {
            assert!(parse_program(&format!("\"{bad}\"")).is_err(), "{bad}");
        }
    }

    /// #5590: a keyword right after the dot is a field name; after a gap the dot is the identity.
    #[test]
    fn a_keyword_after_the_dot_is_a_field_in_jq_mode_5590() {
        for kw in ["then", "elif", "else", "end", "as", "catch", "and", "or"] {
            assert_eq!(
                parse_program(&format!(".{kw}")).map(|p| p.expr).unwrap(),
                Expr::Field(kw.into()),
                ".{kw}"
            );
        }
        assert!(parse_program("if . then 1 end").is_ok());
        assert!(parse_program(". and true").is_ok());
    }
    /// The patterns of the `reduce` an `ireduce` filter parses to, in yq mode.
    fn ireduce_patterns(filter: &str) -> Vec<Pattern> {
        match parse_with_mode_and_extensions(filter, ParserMode::Yq, true).unwrap() {
            Expr::Reduce { patterns, .. } => patterns,
            other => panic!("{filter:?} parsed to {other:?}"),
        }
    }

    /// #6088: an `ireduce` whose update reads the loop variable's node binds the element and one
    /// variable per distinct read, and declines wherever it could not tell which `$i` a read means.
    #[test]
    fn ireduce_node_reads_bind_a_variable_per_distinct_read_6088() {
        // One read, read twice: one variable beside the element.
        let Pattern::Array(vars) =
            &ireduce_patterns(".[] as $i ireduce([]; . + [($i|path), ($i|path)])")[0]
        else {
            panic!("the reads were not bound");
        };
        assert_eq!(vars.len(), 2);
        // Two reads, two variables.
        let Pattern::Array(vars) =
            &ireduce_patterns(".[] as $i ireduce([]; . + [($i|path), ($i|key)])")[0]
        else {
            panic!("the reads were not bound");
        };
        assert_eq!(vars.len(), 3);
    }

    /// #8444: in yq mode a literal string bound yq's `parseInt` reads folds into the static slice
    /// its integer would, so `.a["1":]` and `.a[1:]` are one program; a refused one, and every
    /// string in jq mode, stays a runtime bound.
    #[test]
    fn a_numeric_string_slice_bound_folds_in_yq_mode_8444() {
        let yq = |src: &str| parse_with_mode(src, ParserMode::Yq).expect(src);
        for (string, number) in [
            (".a[\"1\":]", ".a[1:]"),
            (".a[(\"1\"):]", ".a[1:]"),
            (".a[:\"2\"]", ".a[:2]"),
            (".a[\"0\":\"2\"]", ".a[0:2]"),
            (".a[\"-1\":]", ".a[-1:]"),
            (".a[\"0x1\":]", ".a[1:]"),
            (".[\"1\":]", ".[1:]"),
        ] {
            assert_eq!(yq(string), yq(number), "{string}");
        }
        let static_slice = |e: &Expr| {
            let mut found = false;
            super::super::walk::any_subexpr(e, &mut |x| {
                found |= matches!(x, Expr::Slice { .. });
                false
            });
            found
        };
        for src in [".a[\"x\":]", ".a[\"1.5\":]", ".a[\"\":]"] {
            assert!(!static_slice(&yq(src)), "{src}");
        }
        assert!(!static_slice(&parse(".a[\"1\":]").unwrap()));
    }

    #[test]
    fn ireduce_leaves_a_fold_it_cannot_read_as_written_6088() {
        let single = vec![Pattern::Var("i".into())];
        for filter in [
            // No node read.
            ".[] as $i ireduce([]; . + [$i])",
            // A `$i` the update binds again, by every binder there is.
            ".[] as $i ireduce([]; . + [($i|path)] | . as $i | .)",
            ".[] as $i ireduce([]; . + [($i|path)] | . as [$i] | .)",
            ".[] as $i ireduce([]; . + [($i|path)] | (.[] as $i ireduce(0; .)))",
            ".[] as $i ireduce([]; . + [($i|path)] | [foreach .[] as $i (0; .)])",
            ".[] as $i ireduce([]; . + [($i|path)] | def f($i): .; f(1))",
        ] {
            assert_eq!(ireduce_patterns(filter), single, "{filter}");
        }
        // A pattern that is not a single `$i`.
        let patterns = ireduce_patterns(".[] as [$a, $b] ireduce([]; . + [($a|path)])");
        assert_eq!(patterns.len(), 1);
        assert!(matches!(&patterns[0], Pattern::Array(vars) if vars.len() == 2));
    }

    /// #7739: an operator jq compiles into a call is a shadow candidate only in
    /// a jq-mode program that may `def` that call, and never over two constants.
    #[test]
    fn operators_are_shadow_candidates_only_where_a_def_may_reach_them_7739() {
        use super::super::walk::any_subexpr;
        // Every candidate, the ones nested in another's fallback included.
        fn collect(e: &Expr, names: &mut Vec<String>) {
            any_subexpr(e, &mut |x| {
                if let Expr::FuncCall {
                    name,
                    builtin_fallback: Some(fallback),
                    ..
                } = x
                {
                    names.push(name.clone());
                    collect(fallback, names);
                }
                false
            });
        }
        let candidates = |e: &Expr| {
            let mut names = Vec::new();
            collect(e, &mut names);
            names
        };
        // No such `def`: the tree is the one it always was.
        for src in [
            ". + 1",
            "-1",
            "-.",
            "..",
            "@csv",
            "\"a\\(1)\"",
            ".a |= 1",
            ".a += 1",
            ".a = 1",
        ] {
            assert_eq!(
                candidates(&parse(src).unwrap()),
                Vec::<String>::new(),
                "{src}"
            );
        }
        assert!(matches!(parse("-1").unwrap(), Expr::Literal(_)));
        for (src, want) in [
            ("def _plus(a;b): 1; . + 1", &["_plus"][..]),
            ("def _plus(a;b): 1; 1 + 2", &[]),
            ("def _plus(a;b): 1; [1] + {\"a\":[2]}", &[]),
            ("def _plus(a;b): 1; -1 + 2", &["_plus"]),
            ("def _negate: 1; -1", &["_negate"]),
            ("def _equal(a;b): 1; 1 == .", &["_equal"]),
            ("def recurse: 1; ..", &["recurse"]),
            ("def f(recurse): ..; f(1)", &["recurse"]),
            ("def format(f): f; @csv", &["format"]),
            ("def format(f): f; \"a\\(1)b\"", &["format"]),
            ("def _plus(a;b): 1; \"a\\(1)b\"", &["_plus", "_plus"]),
            ("def _modify(p;f): 1; .a |= 1", &["_modify"]),
            ("def _modify(p;f): 1; .a += 1", &["_modify"]),
            ("def _plus(a;b): 1; .a += 1", &["_plus"]),
            ("def _assign(p;v): 1; .a = 1", &["_assign"]),
        ] {
            let mut got = candidates(&parse(src).unwrap());
            got.sort();
            assert_eq!(got, want, "{src}");
        }
        // yq has no such calls.
        let yq = parse_with_mode_and_extensions("def _plus(a;b): 1; . + 1", ParserMode::Yq, true)
            .expect("parses");
        assert_eq!(candidates(&yq), Vec::<String>::new());
    }

    /// #8003: in yq mode, `=`, `|=`, `+=`, `-=`, comparisons and metadata assignments share
    /// precedence 40 with `as` and fold right, while `*=` sits at precedence 42 alongside
    /// `+ - * / % //`.
    #[test]
    fn yq_forty_group_and_mul_assign_precedence_8003() {
        let yq = |src: &str| parse_with_mode(src, ParserMode::Yq).unwrap();
        let yq_ext = |src: &str| parse_with_mode_and_extensions(src, ParserMode::Yq, true).unwrap();

        // `*=` sits at precedence 42, tighter than `=` and `==`, and folds right with `+`.
        assert!(matches!(
            yq(".[0] *= .[1] == 2"),
            Expr::Compare {
                op: CompareOp::Eq,
                left,
                ..
            } if matches!(*left, Expr::CompoundAssign { op: AssignOp::Mul(_), .. })
        ));
        assert!(matches!(
            yq(".[0] *= .[1] = 5"),
            Expr::Assign { path, .. }
                if matches!(*path, Expr::CompoundAssign { op: AssignOp::Mul(_), .. })
        ));
        assert!(matches!(
            yq(".[0] *= .[1] + 5"),
            Expr::CompoundAssign {
                op: AssignOp::Mul(_),
                value,
                ..
            } if matches!(*value, Expr::Arithmetic { op: ArithOp::Add, .. })
        ));
        // `*=` binds tighter than `as`, so `.[0] *= .[] as $x ireduce (0; .)` is a fold.
        assert!(matches!(
            yq(".[0] *= .[] as $x ireduce (0; .)"),
            Expr::Reduce { input, .. }
                if matches!(*input, Expr::CompoundAssign { op: AssignOp::Mul(_), .. })
        ));
        // Precedence-40 operators before `as $x ireduce (...)` lower to yq's runtime error naming
        // the outermost operator.
        for (src, op) in [
            (".[0] = .[] as $x ireduce (0; .)", "ASSIGN"),
            (".[0] |= .[] as $x ireduce (0; .)", "ASSIGN"),
            (".[0] += .[] as $x ireduce (0; .)", "ADD_ASSIGN"),
            (".[0] -= .[] as $x ireduce (0; .)", "SUBTRACT_ASSIGN"),
            (".[0] == .[] as $x ireduce (0; .)", "EQUALS"),
            (".[0] != .[] as $x ireduce (0; .)", "NOT_EQUALS"),
            (".[0] < .[] as $x ireduce (0; .)", "COMPARE"),
            (".[0] tag = .[] as $x ireduce (0; .)", "ASSIGN_TAG"),
            (".[0] *= .[1] = .[] as $x ireduce (0; .)", "ASSIGN"),
            (".[0] += .[1] = .[] as $x ireduce (0; .)", "ADD_ASSIGN"),
        ] {
            let expected = format!("reduce must be given a variables assignment, got {op} instead");
            assert!(
                matches!(
                    yq(src),
                    Expr::Error(Some(msg))
                        if matches!(
                            *msg,
                            Expr::Alternative(ref lit, _)
                                if matches!(**lit, Expr::Literal(Literal::String(ref s)) if s.as_str() == expected)
                        )
                ),
                "{src}"
            );
        }
        // jq-only `//=`, `/=`, `%=` under `--jq-extensions` keep working without a yq op name.
        for op in ["//=", "/=", "%="] {
            let src = format!(".[0] {op} .[] as $x ireduce (0; .)");
            assert!(matches!(yq_ext(&src), Expr::Reduce { .. }), "{src}");
        }
        // jq mode is untouched: `.[0] = .[1] as $x | $x` still binds `$x` on the right of `=`.
        assert!(matches!(
            parse(".[0] = .[1] as $x | $x").unwrap(),
            Expr::Assign { value, .. } if matches!(*value, Expr::As { .. })
        ));
    }
}
