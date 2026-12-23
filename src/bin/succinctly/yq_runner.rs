//! yq-compatible command runner for succinctly.
//!
//! This module implements a yq-compatible CLI interface using the succinctly
//! YAML semi-indexing and jq expression evaluator.

/// The library's `owned_null!`: a null [`OwnedValue`] however it was spelled (#2802).
macro_rules! owned_null {
    () => {
        succinctly::jq::OwnedValue::Null
            | succinctly::jq::OwnedValue::SpelledScalar(succinctly::jq::ScalarKind::Null, _)
    };
}

use anyhow::{Context, Result};
use indexmap::{IndexMap, IndexSet};
use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::{BufWriter, IsTerminal, Read, Write};
use std::path::Path;

use succinctly::jq::document::{
    checked_cursors_key, effective_keys, resolve_display_key, tail_gap_ok, DisplayKeyGuard,
    DocumentCursor, DocumentElements, DocumentFields, DocumentValue, IndentSpec, JsonConvention,
};
use succinctly::jq::escape::AsciiEscapeWriter;
use succinctly::jq::eval_generic::{
    check_nesting_depth, depth_guard_panic_message, eval_each_with_cursor_using,
    eval_with_cursor_using, eval_yq_slice_of_nodes, is_quoted_string_style,
    to_owned as generic_to_owned, to_owned_cursor as generic_to_owned_cursor,
    to_owned_with_comments, to_owned_with_comments_pruned, to_owned_yaml_cursor,
    validate_streamed_cursors, AnchorMark, CommentTree, GenericResult, KeyMeta, LazyElem,
    MappingMergeRecord, MergeEntryRecord, MergeSlotRecord, NodeMeta, ObjectBuilder, SilentKind,
    KEY_STYLE_PLAIN_MERGE, KEY_STYLE_STRING, VALUE_STYLE_STRING,
};
use succinctly::jq::stream::StreamFailure;
use succinctly::jq::{
    self, alias_identity, assert_value_tree_depth, is_alias_sensitive_assign,
    nesting_depth_exceeded_message, nonfinite_display_string, nonfinite_literal_display,
    sync_aliased_paths, sync_merged_members, ArithOp, AssignOp, Builtin, CollectionKey, DefScope,
    EvalError, Expr, FormatType, KeyNote, KeyNotes, Literal, LuaOptions, MergeFlags, MetaSlot,
    NumberRepr, ObjectKey, ObjectMap, OwnedValue, QueryResult, TomlCommentSource, XmlOptions,
    YqOutputEncoder, YqSemantics,
};
use succinctly::json::light::JsonCursor;
use succinctly::json::validate;
use succinctly::json::JsonIndex;
use succinctly::yaml::flow_layout::{flow_continuation, render_flow, FlowItem};
use succinctly::yaml::{
    collect_alias_groups, deeper_yaml_indent, format_float_yq_yaml, format_float_yq_yaml_nested,
    go_yaml_block_scalar, go_yaml_dom_scalar, go_yaml_double_quoted_scalar,
    go_yaml_explicit_key_scalar, go_yaml_forces_double_quotes, go_yaml_key_is_simple,
    go_yaml_resolved_tag, go_yaml_single_quoted_line_feed, go_yaml_tagged_str_scalar,
    go_yaml_unicode_separator_scalar, opens_block_scalar, resolve_plain_yq, stream_json_sequence,
    stream_yaml_sequence, ResolvedScalar, YamlCursor, YamlIndex, YamlValue,
};

use super::m2_gate::{
    can_use_m2_streaming_yq, eval_all_key_rename_per_document, eval_all_matches_per_document,
    is_array_of_nodes, is_slice_of_nodes,
};
use super::{FrontMatterMode, InputFormat, OnError, OutputFormat, YqCommand};
use crate::cli::front_matter;
use crate::cli::output::{
    self, exit_codes, flush_then_err, ColorScheme, DiagStyle, ErrorSink, InputLocation,
    JsonFormatOpts, LoudFlushWriter, OutSink, Terminator,
};

mod go_yaml_color;
mod input_csv;
mod input_decode;
mod input_ini;
mod input_props;
mod input_toml;
mod input_xml;
mod input_xml_tables;
mod node_info;
use go_yaml_color::YamlColorizer;
use input_decode::{TranscodeOptions, TranscodedInput};
use succinctly::text::stream_region::{current_region, StreamRegion};
mod ea_presentation;
mod fold_copies;
mod reshape_presentation;
mod source_positions;
mod source_presentation;

mod sinks;
use sinks::*;

/// Apply `--ascii-output` to a JSON render (#1700).
///
/// Wraps `$sink` in [`AsciiEscapeWriter`] when the flag is set and passes it
/// through untouched when it is not, so the default path keeps exactly the
/// code it had before — no per-write branch, and no extra layer between the
/// M2 streamers and the writer (the `if` costs one predictable test per
/// streaming call, not one per character). `$body` is duplicated across the
/// two arms, but the `--ascii-output` arm streams through one shared
/// `&mut dyn AsciiSink` (#1993), so each streamer is instantiated once for it
/// rather than once per sink type.
///
/// Why the `dyn`: #1983's first version wrapped each sink in a concrete
/// `AsciiEscapeWriter`, which monomorphized every streamer a second time across
/// the six use sites — +108 KB (+1.3%) of release binary on arm64 and +123 KB
/// (+1.1%) on x86_64, and an interleaved A/B of the *default* path reading
/// +0.49% median with all 8 rows slower on a 7950X (`.` and `.[]` over 1 MB and
/// 10 MB `users`/`navigation`, against a control floor of −0.00% / 4-of-8). The
/// shared sink took back 62 KB (arm64) and 74 KB (x86_64) of that and put the
/// 7950X's default path at −1.12% median, 2 of 8 slower, against a −0.03%
/// control floor; the M4 Pro reads +0.18% against a −0.41% floor. The price is a
/// virtual call per write on the `--ascii-output` path itself, +0.8% (M4 Pro)
/// and +0.9% (7950X) median there, which the flag's rarity accepts. The
/// distinct sink types (`ColorSink` five times, the `--inplace` `FmtWriter`
/// once) still each instantiate the default arm, which is the pre-#1983 count;
/// folding the escaping into `ColorSink` itself would remove the rest, at the
/// cost of a branch in every `write_str` of the default path. See
/// `docs/parsing/yaml.md` (O13).
///
/// Escaping the *sink* rather than teaching the streamers an `ascii` flag is
/// sound because of a property of JSON rather than of any particular writer —
/// see [`AsciiEscapeWriter`]'s own comment for that argument. What it buys is
/// that the flag cannot be missed at one of the streamers' three separate
/// string-writing routes (`stream_json_string` and the two quoted-scalar
/// transcoders); what it costs is that every JSON write route *in this file*
/// has to go through this macro instead. Since `can_stream_json_output_style`
/// no longer excludes `--ascii-output`, a route that skipped it would stream
/// raw UTF-8 under the flag.
///
/// Three of the six use sites are reachable — both arms of `stream_cursor!`
/// and `--slurp`'s `stream_json_sequence` — and
/// `test_ascii_output_covers_every_live_json_route_1700` in
/// `tests/yq_cli_tests.rs` pins those against exactly that failure. The other
/// three (the two `stream_json_document` calls and `--inplace`'s direct
/// `FmtWriter`) are in `_ =>` arms this file documents as defensive fallbacks
/// no input reaches, so they carry the wrap without a test to hold it: a
/// probe at each of the six sites showed every non-`--slurp` invocation —
/// file, multi-document, `--inplace` and `-C` alike — landing on the identity
/// arm. Wrap them anyway; #757's lesson in `docs/compliance/yq/limitations.md`
/// is that routes move, and this is the loss such a move would cause.
macro_rules! json_ascii {
    ($ascii:expr, $sink:expr, |$out:ident| $body:expr) => {{
        let sink = $sink;
        if $ascii {
            let mut escaped = AsciiEscapeWriter::new(sink);
            let mut shared: &mut dyn AsciiSink = &mut escaped;
            let $out = &mut shared;
            $body
        } else {
            let $out = sink;
            $body
        }
    }};
}

mod config;
use config::*;

mod display_keys;
use display_keys::*;

mod read_input;
use read_input::*;

mod split_docs;
use split_docs::*;

mod gather_docs;
use gather_docs::*;

mod parse_docs;
use parse_docs::*;

mod evaluate;
use evaluate::*;

// `is_alias_sensitive_assign` (and its `contains_assign` half) moved into the
// library (`jq::is_alias_sensitive_assign`, #1351) so the alias-identity
// redirect's `|=` terminal rule and this file's alias-sync/presentation gates
// read one definition.

/// One step of a *statically resolvable* write path (#870).
///
/// A negative index is kept exactly as written: `-1` only means anything
/// relative to the container it lands in, so
/// [`reconcile_presentation_at_depth`] resolves it once it has that
/// container in hand.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum PathStep {
    Key(String),
    Index(i64),
    /// Every member of the node at the path (`.[]`): a write of a closed literal through it
    /// (`.[] |= [1]`) reaches each child, whichever key or slot it holds (#7236). Only
    /// [`collect_write_targets`] makes one, for `=` and `|=` with a closed literal, alone or beside
    /// other writes of the pipe.
    Each,
    /// A spelled integer key (`.m[0x1]`, `.s[01]`, #7999) as the AST names it: the key of that
    /// text in a mapping, the slot of that value anywhere else. [`collect_write_targets`]
    /// resolves it against the document into a [`PathStep::Key`] or [`PathStep::Index`] before
    /// anything else reads the path, and `chained_write_stages` into the index.
    Spelled(i64, String),
}

/// What a write did at the path it resolved to (#870).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteKind {
    /// `=`, `|=`, a compound assign or `//=`: the node **at** the path was
    /// rewritten in place.
    Set,
    /// `del(...)`: the node at the path was removed from its parent, so the
    /// parent's later children all shifted down one slot.
    Del,
}

/// Structural shape of a wholesale array write at a [`WriteTarget`] (#7070, #8770, #7236).
#[derive(Clone, Debug, PartialEq, Eq)]
enum ArrayWriteShape {
    None,
    /// Appends one string literal (`+= "z"`, `|= . + "z"`, `= PATH + "z"`, #7070): yq copies the
    /// quote style of the sequence's first element onto it.
    AppendsString,
    /// Reverses the sequence in place: `|= reverse` (#8770) or `= (PATH | reverse)` (#2511).
    Reverses,
    /// Keeps one run of the sequence in place: `|= .[S:E]` or `= (PATH | .[S:E])` (#2511).
    Slices(Option<i64>, Option<i64>),
    /// Builds a sequence directly from static indices of the sequence itself: `|= [.[1], .[0]]`
    /// or `= [.a[1], .a[0]]` (#7236).
    Indices(Box<[i64]>),
    /// Pipe update containing a bare closed-literal stage (`|= (... | [7, 8, 9] | ...)`, #8462).
    PipeLiteral,
}

impl ArrayWriteShape {
    /// Whether this shape rearranges elements by exact index without making new non-null values.
    fn is_reshape(&self) -> bool {
        matches!(self, Self::Reverses | Self::Slices(..) | Self::Indices(_))
    }

    /// The shape of a stage that rearranges its input without making any element.
    fn of_reshape(expr: &Expr) -> Self {
        match strip_parens(expr) {
            Expr::Builtin(Builtin::Reverse) => Self::Reverses,
            Expr::Slice { start, end, .. } => Self::Slices(*start, *end),
            Expr::Array(inner) => Self::indices_of(&[], inner),
            _ => Self::None,
        }
    }

    /// Static index selection `[PREFIX[i0], PREFIX[i1], ...]` (#7236).
    fn indices_of(prefix: &[PathStep], inner: &Expr) -> Self {
        array_literal_items(inner)
            .into_iter()
            .map(|item| {
                let mut steps = Vec::new();
                if !static_path_steps(item, &mut steps)
                    || steps.len() != prefix.len() + 1
                    || steps[..prefix.len()] != *prefix
                {
                    return None;
                }
                match steps.last() {
                    Some(PathStep::Index(idx)) => Some(*idx),
                    _ => None,
                }
            })
            .collect::<Option<Vec<i64>>>()
            .filter(|indices| !indices.is_empty())
            .map_or(Self::None, |indices| {
                Self::Indices(indices.into_boxed_slice())
            })
    }

    /// The shape of `PATH = value` when `value` is `PATH` itself rearranged (#2511, #7236).
    fn of_self_reshape(path: &Expr, value: &Expr) -> Self {
        let mut written = Vec::new();
        if !static_path_steps(path, &mut written) {
            return Self::None;
        }
        match strip_parens(value) {
            Expr::Pipe(stages) => {
                let mut source = Vec::new();
                match stages.split_last() {
                    Some((last, read))
                        if read.iter().all(|s| static_path_steps(s, &mut source))
                            && written == source =>
                    {
                        Self::of_reshape(last)
                    }
                    _ => Self::None,
                }
            }
            Expr::Array(inner) => Self::indices_of(&written, inner),
            _ => Self::None,
        }
    }

    /// For each result element of a `len`-element sequence so rearranged, the slot it came from
    /// (`None` for an out-of-bounds index that yields `null`).
    fn sources(&self, len: usize) -> Option<Vec<Option<usize>>> {
        match self {
            Self::Reverses => Some((0..len).rev().map(Some).collect()),
            Self::Slices(start, end) => {
                let bound = |b: i64| {
                    let from_end = usize::try_from(b.unsigned_abs()).unwrap_or(usize::MAX);
                    if b < 0 {
                        len.saturating_sub(from_end)
                    } else {
                        from_end.min(len)
                    }
                };
                let start = start.map_or(0, bound);
                Some(
                    (start..end.map_or(len, bound).max(start))
                        .map(Some)
                        .collect(),
                )
            }
            Self::Indices(indices) => {
                Some(indices.iter().map(|&idx| resolve_index(idx, len)).collect())
            }
            Self::None | Self::AppendsString | Self::PipeLiteral => None,
        }
    }
}

/// A path a write actually touched, plus what it did there (#870).
#[derive(Clone, Debug)]
struct WriteTarget {
    path: Vec<PathStep>,
    kind: WriteKind,
    /// The written value is a closed literal — it reads nothing from the
    /// document, so every node it produces is freshly constructed and can
    /// have inherited no presentation from anything. See
    /// [`is_closed_literal`].
    fresh: bool,
    /// The written value is another node of the document (`= .j`, `= $x`), not a closed literal:
    /// in yq it brings that node's own presentation along (#4113).
    copies: bool,
    /// Which write of the pipe this is, in execution order (#2512). The paths of one
    /// `del(.arr[0], .arr[2])` share a stage and name slots of the same array; a later stage's
    /// static index is read after every earlier `del` has renumbered it.
    stage: usize,
    /// Structural shape of a wholesale array write at this path (#7070, #8770).
    array_shape: ArrayWriteShape,
    /// #8137: the keys the written value spells as string literals (`= {"1": 5}`), when one of
    /// them reads as another type once plain; see [`mark_string_keys`].
    literal_keys: Option<Box<LiteralKeys>>,
    /// #8137: the positions in `path` of a [`PathStep::Key`] resolved from an integer the filter
    /// spells (`.m[0x1]`, [`resolve_spelled_steps`]), which yq makes an integer key, not a string.
    spelled_keys: Vec<usize>,
}

/// Collect the [`PathStep`]s of a *static* navigation chain, returning
/// `false` for anything whose resolved path is not a single, document-
/// independent sequence known from the AST alone.
///
/// Accepts exactly `Identity`/`Field`/`Index` chained through `Pipe`, plus
/// the `Paren`/`Optional` wrappers [`is_alias_sensitive_assign`] already
/// unwraps. Everything else — `Iterate` (`.[]`), a computed key
/// (`IndexExpr`), a slice, a `Comma`, a function call — is rejected, and
/// its caller falls back to the pre-#870 lockstep walk.
///
/// Constant keys never need special handling here: the parser folds
/// `.["a"]` into [`Expr::Field`] and `.[0]` into [`Expr::Index`] (see
/// [`Expr::IndexExpr`]'s own doc comment), so a static chain is always
/// spelled with those two variants. [`Expr::Index`]'s `key` slot only
/// carries a *spelling* for `path()` output; `idx` is what navigation —
/// and therefore reconciliation — actually uses.
/// The elements of an array literal's body: the parser stores `[a, b]` as
/// `Array(Comma([a, b]))` and a one-element `[a]` as `Array(a)`.
fn array_literal_items(inner: &Expr) -> Vec<&Expr> {
    match inner {
        Expr::Comma(items) => items.iter().collect(),
        single => vec![single],
    }
}

/// [`static_path_steps`] for a path spelled as an array literal of string
/// and integer literals (`["arr", 0]`), the form `setpath`/`delpaths` take.
fn literal_path_steps(expr: &Expr, out: &mut Vec<PathStep>) -> bool {
    let Expr::Array(inner) = expr else {
        return false;
    };
    array_literal_items(inner).iter().all(|item| match item {
        Expr::Literal(Literal::String(key)) => {
            out.push(PathStep::Key(key.to_string()));
            true
        }
        Expr::Literal(Literal::Int(idx)) => {
            out.push(PathStep::Index(*idx));
            true
        }
        // The parser keeps an integer literal's spelling (`NumberLiteral`,
        // #1008); only a plain integer spelling names an index.
        Expr::Literal(Literal::NumberLiteral(_, text)) => match text.parse::<i64>() {
            Ok(idx) => {
                out.push(PathStep::Index(idx));
                true
            }
            Err(_) => false,
        },
        _ => false,
    })
}

fn static_path_steps(expr: &Expr, out: &mut Vec<PathStep>) -> bool {
    static_path_steps_each(expr, false, out)
}

/// [`static_path_steps`], reading `.[]` as a [`PathStep::Each`] when `each` is set (#7236).
fn static_path_steps_each(expr: &Expr, each: bool, out: &mut Vec<PathStep>) -> bool {
    match expr {
        Expr::Identity => true,
        Expr::Iterate if each => {
            out.push(PathStep::Each);
            true
        }
        Expr::Field(name) => {
            out.push(PathStep::Key(name.clone()));
            true
        }
        Expr::Index { idx, .. } => {
            out.push(PathStep::Index(*idx));
            true
        }
        // #2126: `del(.["a"][0])` keeps the bracket form; it is `del(.a[0])` to the reconcile.
        // #7999: a spelled integer key is a field or an index, which the document decides.
        // #8484: substituted integer literals (`0 as $i | del(.[$i])`) stay `IndexExpr` too.
        Expr::IndexExpr { target, key } => {
            let Some(step) = static_comma_key_step(key) else {
                return false;
            };
            static_path_steps_each(target, each, out) && {
                out.push(step);
                true
            }
        }
        // #3551: bare `first` is yq's path step to a sequence's element 0
        // (`del(first)` on `[1,2]` is `[2]`), so a delete through it shifts
        // the same positions `del(.[0])` does. Without this arm the
        // reconcile gave up on the write and fell back to positional
        // lockstep, which put `# one` on what had been the second item and
        // swapped anchors. A mapping never reaches a write through `first`
        // (the evaluator refuses it), and on an empty sequence, a scalar or
        // `null` it names no path, so the document -- and the reconcile --
        // is untouched either way.
        Expr::Builtin(Builtin::First) => {
            out.push(PathStep::Index(0));
            true
        }
        Expr::Paren(inner) | Expr::Optional(inner) => static_path_steps_each(inner, each, out),
        Expr::Pipe(stages) => stages.iter().all(|s| static_path_steps_each(s, each, out)),
        _ => false,
    }
}

/// The path whose key or slot `del(lhs)` removes when `lhs` ends in a run of slices (#8461), or
/// `None` for any other `lhs`.
///
/// yq's `del(X[S:T])`, and any longer run (`X[S:T][U:V]`, `X | .[S:T]`), removes `X` itself rather
/// than the sliced elements (`yq_del_slice_outcome` in the evaluator, #1116/#1219), so the
/// reconcile has to see a `del` of `X`: without it a sequence's later elements keep the comments
/// and anchors of the slot they moved into.
///
/// `None` also for a run with nothing in front of it (`del(.[0:1])` is a no-op in yq) and for a
/// prefix that is not static. A computed bound may produce no value and so delete nothing. In a
/// sequence the reconcile notices that from the length it gets back, but a mapping key it would
/// take for removed and written again, so a computed bound is read only after an index.
fn del_slice_run_prefix(lhs: &Expr) -> Option<Vec<PathStep>> {
    fn leaves<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match expr {
            Expr::Paren(inner) | Expr::Optional(inner) => leaves(inner, out),
            Expr::Pipe(stages) => stages.iter().for_each(|s| leaves(s, out)),
            other => out.push(other),
        }
    }
    let mut steps = Vec::new();
    leaves(lhs, &mut steps);
    let mut cut = steps.len();
    let mut computed = false;
    while let Some(last) = steps[..cut].last() {
        match last {
            Expr::Slice { .. } => {}
            // The yq parser's `E[S:T]` with a computed bound: `E | .[S:T]` (#8438).
            Expr::SliceExpr { target, .. } if matches!(**target, Expr::Identity) => {
                computed = true;
            }
            _ => break,
        }
        cut -= 1;
    }
    if cut == steps.len() {
        return None;
    }
    let mut path = Vec::new();
    if !steps[..cut].iter().all(|s| static_path_steps(s, &mut path)) {
        return None;
    }
    match path.last() {
        Some(PathStep::Index(_)) => Some(path),
        Some(_) if !computed => Some(path),
        _ => None,
    }
}

/// `expr` without its enclosing parentheses.
fn strip_parens(expr: &Expr) -> &Expr {
    match expr {
        Expr::Paren(inner) => strip_parens(inner),
        other => other,
    }
}

/// Whether `value` is a `+` or `*` chain whose leftmost operand is `path` (`.a = .a + ...`,
/// `.a = .a * ...`, `.a = (.a + ["z"]) + ["w"]`, #7070): such a write extends `path` itself
/// rather than copying another container's flow style onto an empty `[]` / `{}`.
fn is_self_merge_assign(path: &Expr, value: &Expr) -> bool {
    let target = strip_parens(path);
    let mut cur = strip_parens(value);
    let mut saw_merge = false;
    while let Expr::Arithmetic {
        op: ArithOp::Add | ArithOp::Mul(_),
        left,
        ..
    } = cur
    {
        saw_merge = true;
        cur = strip_parens(left);
    }
    saw_merge && cur == target
}

/// Whether `expr` is a string literal written in the filter (`"z"`), parentheses aside (#7070).
fn is_string_literal(expr: &Expr) -> bool {
    matches!(strip_parens(expr), Expr::Literal(Literal::String(_)))
}

/// Whether `expr` produces a value that reads nothing from the document, so
/// every node in it is freshly constructed (#870).
///
/// Real yq carries presentation on node identity: `.o = {"a": "1"}` drops
/// `a`'s old comment because the `"1"` in the filter is a *new* scalar node,
/// while `.o = {"a": .o.a}` keeps it because that one is the original node
/// arriving by a different route (both verified against yq v4.53.3).
/// Provable closedness is the half of that distinction reachable without a
/// shared-node value model (#1351 closed the alias half of that model with a
/// path redirect, not a shared node, so this half still stands alone).
///
/// Deliberately one-directional: `true` means "certainly constructed", and
/// anything not on this list answers `false` even when it happens to be
/// closed. A false `true` would *discard* presentation the document really
/// owns, so the burden of proof sits on the destructive answer.
/// Whether an `Expr::Update` body replaces its target with a fresh literal (#6861, #8462).
fn update_replaces_with_literal(expr: &Expr) -> bool {
    let id_lit = |e: &Expr| match strip_parens(e) {
        Expr::Assign { path, value } => {
            matches!(strip_parens(path), Expr::Identity) && is_closed_literal(value)
        }
        Expr::Builtin(Builtin::SetPath(p, v)) => {
            matches!(strip_parens(p), Expr::Array(i) if array_literal_items(i).is_empty())
                && is_closed_literal(v)
        }
        _ => false,
    };
    match strip_parens(expr) {
        Expr::Pipe(stages) => is_closed_literal(expr) || stages.iter().any(id_lit),
        other => is_closed_literal(other) || builds_bool(other) || id_lit(other),
    }
}

fn is_closed_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Literal(_) => true,
        Expr::Array(inner) | Expr::Paren(inner) | Expr::Negate(inner) => is_closed_literal(inner),
        Expr::Comma(parts) => parts.iter().all(is_closed_literal),
        // `[1] | .` reads nothing either: the stages after the first only pass it on (#7236). `debug`
        // is one of them, as in `is_value_identity_stage`.
        Expr::Pipe(stages) => match stages.split_first() {
            Some((first, rest)) => {
                is_closed_literal(first)
                    && rest
                        .iter()
                        .all(|s| is_value_identity_stage(strip_parens(s)))
            }
            None => false,
        },
        Expr::Arithmetic { left, right, .. } => is_closed_literal(left) && is_closed_literal(right),
        Expr::Object(entries) => entries.iter().all(|e| {
            let key_closed = match &e.key {
                ObjectKey::Literal(_) => true,
                ObjectKey::Bare => false,
                ObjectKey::Expr(k) => is_closed_literal(k),
            };
            key_closed && is_closed_literal(&e.value)
        }),
        _ => false,
    }
}

/// Whether `expr` ends in a comparison or a boolean operator, whose result yq builds as a new
/// node: `.a = (.b == 1)` writes `true` over an `a: True` it equals, as a literal does (#8524).
/// `//` is not one, it hands on the node it picked.
fn builds_bool(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => builds_bool(inner),
        Expr::Pipe(stages) => stages.last().is_some_and(builds_bool),
        Expr::Compare { .. } | Expr::And(..) | Expr::Or(..) | Expr::Not => true,
        _ => false,
    }
}

/// Whether the filter was parsed with `--jq-extensions`, whose `{name: v}` spells a key as a bare
/// identifier the AST keeps as a literal key (#8137): [`KeyShape::of`] then knows nothing.
static JQ_EXTENSION_KEYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a key spelled `key` would read back as another type than a string if it were written
/// plain: what go-yaml's encoder quotes a string for (#8137).
fn key_reads_as_non_string(key: &str) -> bool {
    go_yaml_resolved_tag(key) != "!!str"
}

/// The keys a mapping construction in the filter spells as string literals (#8137), with the shape
/// of the value under each: `{"1": {"2": 5}}` gives `1` and, under it, `2`. Only a mapping
/// construction every key of which is a distinct string literal says anything; nothing is known
/// about any other value, a sequence construction included, whose elements a generator or `empty`
/// puts out of step with the values it makes (`[.l[], {"1": 5}]`).
#[derive(Clone, Debug)]
enum KeyShape {
    /// A mapping construction: each key it spells as a string literal, with its value's shape.
    Object(Vec<(String, Self)>),
    /// Anything else.
    Opaque,
}

impl KeyShape {
    fn of(expr: &Expr) -> Self {
        Self::single(expr).unwrap_or(Self::Opaque)
    }

    /// The shape of `expr` when it is certain to yield exactly one value: a literal scalar
    /// ([`Self::Opaque`], no keys of its own) or a mapping construction every value of which is one
    /// such in turn. `None` for anything else. A value that can yield nothing (`.e[]`,
    /// `select(false)`) leaves the document as it was, keys and all, and one that reads the
    /// document (`.a`) can yield nothing or several, so a construction with one says nothing.
    fn single(expr: &Expr) -> Option<Self> {
        match expr {
            Expr::Paren(inner) => Self::single(inner),
            Expr::Literal(_) => Some(Self::Opaque),
            // Under `--jq-extensions` a bare identifier (`{true: 5}`) is a literal key too, which yq
            // reads as the bool it spells, and the tree cannot tell it from `"true"`.
            Expr::Object(_) if JQ_EXTENSION_KEYS.load(std::sync::atomic::Ordering::Relaxed) => None,
            // A key spelled any other way can have the same text as a literal one (`{"1": 5, 1: 6}`,
            // `{"1": 5, (1): 6}`, where yq keeps the integer key), and a literal key written twice
            // takes its last value (`{"a": {"1": 5}, "a": .x}`), so a construction with either says
            // nothing about its keys.
            Expr::Object(entries) => {
                let mut seen = std::collections::HashSet::new();
                entries
                    .iter()
                    .map(|entry| match &entry.key {
                        ObjectKey::Literal(key) if seen.insert(key.as_str()) => {
                            Some((key.clone(), Self::single(&entry.value)?))
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()
                    .map(Self::Object)
            }
            _ => None,
        }
    }

    /// Whether some key of the shape reads as another type once plain, so has to be marked.
    fn needs_marks(&self) -> bool {
        match self {
            Self::Object(entries) => entries
                .iter()
                .any(|(key, value)| key_reads_as_non_string(key) || value.needs_marks()),
            Self::Opaque => false,
        }
    }

    /// Mark in `tree` each key of `value` the shape spells as a string literal and the write
    /// leaves a string: every one `pristine` (the node the construction was written into, `None`
    /// for one it replaced) did not hold, and the held ones `how` says yq re-creates
    /// ([`KeyWrite`], #8161).
    fn mark(
        &self,
        value: &OwnedValue,
        tree: &mut CommentTree,
        pristine: Option<&OwnedValue>,
        how: KeyWrite,
    ) {
        if let (Self::Object(entries), OwnedValue::Object(members)) = (self, value) {
            let held = match pristine {
                Some(OwnedValue::Object(held)) => Some(held),
                _ => None,
            };
            for (key, shape) in entries {
                let Some(member) = members.get(key) else {
                    continue;
                };
                // `Some(below)`: mark the key and go on under it, comparing with `below`.
                let step = match (held.and_then(|held| held.get(key)), how) {
                    // yq's `*?` creates no key, so one in the result is not its string.
                    (
                        None,
                        KeyWrite::Merge {
                            only_existing: true,
                            ..
                        },
                    ) => None,
                    (None, _) => Some((true, None)),
                    // yq's `+` takes the new value whole under a key that is the same string.
                    // One spelled like another type may be the document's integer, beside which
                    // yq adds the string key, and the DOM holds only one of the two.
                    (Some(_), KeyWrite::Add) => {
                        (!key_reads_as_non_string(key)).then_some((false, None))
                    }
                    // yq's `*n` writes only what the document lacks, under a held key too.
                    (Some(below), KeyWrite::Merge { only_new: true, .. }) => {
                        Some((false, Some(below)))
                    }
                    // yq's `*` writes the construction's key node over the held one, so the held
                    // key is the construction's string. It drops the key's anchor, which the
                    // tree keeps, so an anchored key stays as it was.
                    (
                        Some(below),
                        KeyWrite::Merge {
                            only_new: false, ..
                        },
                    ) => Some((tree.key_anchor(key).is_none(), Some(below))),
                    (Some(_), KeyWrite::Replace | KeyWrite::Other) => None,
                };
                let Some((mark, below)) = step else {
                    continue;
                };
                if mark && key_reads_as_non_string(key) {
                    tree.mark_key_as_string(key);
                }
                if shape.needs_marks() {
                    if let Some(child) = tree.field_mut_or_insert(key) {
                        shape.mark(member, child, below, how);
                    } // patchcov: coverage tolerate-line reason="unreachable: an object value never has an array tree, so the child is always there (#8137)"
                }
            }
        }
    }
}

/// What a write does with a key of the node at its path that its value spells too (#8161).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyWrite {
    /// `=`, `|=`, `setpath`: the value replaces the node, so every key of it is the value's own.
    Replace,
    /// `+=`: a shallow add, which appends to a sequence and adds to a mapping.
    Add,
    /// `*=`: a deep merge. With `only_new` (`*=n`) it leaves what is there, and with
    /// `only_existing` (`*=?`) it creates no key.
    Merge { only_new: bool, only_existing: bool },
    /// Any other compound assignment: a held key is left alone.
    Other,
}

impl KeyWrite {
    fn of_compound(op: &AssignOp) -> Self {
        match op {
            AssignOp::Add => Self::Add,
            AssignOp::Mul(flags) => Self::Merge {
                only_new: flags.only_new,
                only_existing: flags.only_existing,
            },
            AssignOp::Sub | AssignOp::Div | AssignOp::Mod => Self::Other,
        }
    }
}

/// The keys a write's value spells as string literals ([`KeyShape`], #8137), and what the write
/// does with a key the node already held ([`KeyWrite`]).
#[derive(Clone, Debug)]
struct LiteralKeys {
    shape: KeyShape,
    how: KeyWrite,
}

impl LiteralKeys {
    /// `None` when no key of `value` needs marking, which is every write but a rare one.
    fn of(value: &Expr, how: KeyWrite) -> Option<Box<Self>> {
        let shape = KeyShape::of(value);
        shape.needs_marks().then(|| Box::new(Self { shape, how }))
    }

    fn replaces(&self) -> bool {
        self.how == KeyWrite::Replace
    }

    /// [`KeyShape::mark`] on the node at the write's path. `+=` on a sequence appends the value as
    /// one new element (`.m += {"1": 5}` over `m: [1]`), whose keys are all the value's own
    /// (#8161); an appended sequence is [`KeyShape::Opaque`] and marks nothing. In a document
    /// [`mark_string_keys`] marks as before #8161 (`as_before`), a held key is left alone
    /// whatever the write.
    fn mark(
        &self,
        result: &OwnedValue,
        tree: &mut CommentTree,
        pristine: Option<&OwnedValue>,
        as_before: bool,
    ) {
        let how = match self.how {
            KeyWrite::Add | KeyWrite::Merge { .. } if as_before => KeyWrite::Other,
            how => how,
        };
        match (result, pristine) {
            (OwnedValue::Array(items), Some(OwnedValue::Array(held))) if how == KeyWrite::Add => {
                if let Some(last) = items.last().filter(|_| items.len() == held.len() + 1) {
                    if let Some(child) = tree.item_mut_or_fill(held.len(), items.len()) {
                        self.shape.mark(last, child, None, KeyWrite::Replace);
                    } // patchcov: coverage tolerate-line reason="unreachable: an array value has an array tree of its length, a silent one or a leaf, so the slot is always there (#8161)"
                }
            }
            _ => self.shape.mark(result, tree, pristine, how),
        }
    }
}

/// Whether some mapping of `value` writes a key twice. The tree holds one entry per key's text for
/// all of them, so a mark meant for one would quote the key of another (#8161).
fn writes_a_key_twice(value: &OwnedValue) -> bool {
    match value {
        OwnedValue::Object(members) => {
            members.has_shadows() || members.values().any(writes_a_key_twice)
        }
        OwnedValue::Array(items) => items.iter().any(writes_a_key_twice),
        _ => false,
    }
}

/// Give each of `targets` the string-literal keys of `value` ([`LiteralKeys::of`]). Always `true`,
/// to chain after the push it follows.
fn attach_literal_keys(targets: &mut [WriteTarget], value: &Expr, how: KeyWrite) -> bool {
    if let Some(keys) = LiteralKeys::of(value, how) {
        for target in targets {
            target.literal_keys = Some(keys.clone());
        }
    }
    true
}

/// The integer `text` spells in plain decimal (`0`, `-1`), `None` for any other spelling.
fn plain_index(text: &str) -> Option<i64> {
    text.parse::<i64>().ok().filter(|n| n.to_string() == text)
}

/// Whether a path step naming `key` names it as a string [`mark_string_keys`] has to mark. Not `~`:
/// the parser folds yq's `.m[~]`, the key `~` that yq types as a null (#8107), into the same step as
/// `.m["~"]`, so the step cannot say which it was, and `~` stays as it was written before.
fn path_key_needs_mark(key: &str) -> bool {
    key != "~" && key_reads_as_non_string(key)
}

impl WriteTarget {
    /// Whether this write can create a key [`mark_string_keys`] has to mark.
    fn may_create_string_key(&self) -> bool {
        self.kind == WriteKind::Set
            && (self.literal_keys.is_some()
                || self.path.iter().enumerate().any(|(i, step)| {
                    matches!(step, PathStep::Key(key) if path_key_needs_mark(key))
                        && !self.spelled_keys.contains(&i)
                }))
    }
}

/// Whether `expr` is one single write ([`is_lone_write`]) with nothing but `del`s before and after
/// it. A `del` creates no key, so the keys that write spells are still the ones to mark:
/// `del(.d[0]) | .m = {"1": 6}` writes the string key `"1"` (#9193).
fn is_one_write_among_dels(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    let mut writes = stages
        .iter()
        .filter(|stage| !matches!(strip_parens(stage), Expr::Builtin(Builtin::Del(_))));
    matches!((writes.next(), writes.next()), (Some(write), None) if is_lone_write(write))
}

/// Whether `expr` is a single write and nothing else (#8137): one `=`, `|=`, compound assignment,
/// `//=` or `setpath`, with no stage before or after it. Only then is a key absent from the document
/// one the write itself created, and the key the result holds the one the write left: an earlier
/// stage can reorder a sequence the pristine document is matched against by position, rename or
/// fill a node, and a later one can replace the node or write the key again as an integer
/// (`.m["1"] = 5 | .m = {1: 6}`), so [`mark_string_keys`] marks nothing for any other filter,
/// leaving the key bare as before.
///
/// A left side with a `,` in it writes several paths, which can name one key twice, once as an
/// integer and once as a string (`(.m[1], .m["1"]) += "z"`, where yq keeps the integer key), so
/// it is not one write either.
fn is_lone_write(expr: &Expr) -> bool {
    let path = match strip_parens(expr) {
        Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::AlternativeAssign { path, .. } => path,
        Expr::Builtin(Builtin::SetPath(..)) => return true,
        _ => return false,
    };
    !jq::walk::any_subexpr(path, &mut |e| matches!(e, Expr::Comma(_)))
}

/// A string key a `del` removed and a later stage writes again is a string still, quoted where its
/// plain spelling would read as another type (`del(.env[] | select(. == "old")) | .env["8080"] = 1`,
/// #9193). It is not where an integer spells it (`.m[8080] = 1`, `.m += {8080: 1}`), which yq
/// makes an integer key, nor where the node was copied from another, which brings its own keys.
fn mark_recreated_string_keys(
    expr: &Expr,
    pristine_tree: &CommentTree,
    result: &OwnedValue,
    tree: &mut CommentTree,
    targets: &[WriteTarget],
) {
    let spelled_as_integer = |key: &str| {
        jq::walk::any_subexpr(expr, &mut |e| {
            matches!(e, Expr::Object(entries) if entries.iter().any(|entry| matches!(
                &entry.key,
                ObjectKey::Expr(spelled) if matches!(
                    static_comma_key_step(spelled),
                    Some(PathStep::Index(n)) if n.to_string() == key
                )
            )))
        })
    };
    // Checked in the order of their cost: nearly every `del` names a key nothing writes again, and
    // looking through all of `targets` for each of them would be quadratic.
    for del in targets.iter().filter(|t| t.kind == WriteKind::Del) {
        let Some((PathStep::Key(key), parent)) = del.path.split_last() else {
            continue;
        };
        if !path_key_needs_mark(key) || !is_recreated_quoted(pristine_tree, result, parent, key) {
            continue;
        }
        let written_otherwise = targets.iter().any(|t| {
            t.kind == WriteKind::Set
                && (t.copies && parent.starts_with(&t.path)
                    || t.path.starts_with(parent)
                        && matches!(t.path.get(parent.len()), Some(PathStep::Index(n)) if n.to_string() == *key))
        });
        if written_otherwise || spelled_as_integer(key) {
            continue;
        }
        if let Some(node) = tree_node_mut(tree, result, parent) {
            node.mark_key_as_string(key);
        }
    }
}

/// Whether `result` holds `key` again in the mapping at `parent`, and the document spelled it
/// with quotes there.
fn is_recreated_quoted(
    pristine_tree: &CommentTree,
    result: &OwnedValue,
    parent: &[PathStep],
    key: &str,
) -> bool {
    let (mut held, mut value) = (pristine_tree, result);
    for step in parent {
        match (step, value) {
            (PathStep::Key(k), OwnedValue::Object(members)) => {
                let Some(member) = members.get(k.as_str()) else {
                    return false;
                };
                (held, value) = (held.field(k), member);
            }
            (PathStep::Index(i), OwnedValue::Array(items)) => {
                let Some(at) = resolve_index(*i, items.len()) else {
                    return false;
                };
                (held, value) = (held.at_index(at), &items[at]);
            }
            _ => return false,
        }
    }
    matches!(value, OwnedValue::Object(members) if members.contains_key(key))
        && is_quoted_string_style(held.key_style(key))
}

/// The node of `tree` at `path`, which `result` holds.
fn tree_node_mut<'t>(
    mut tree: &'t mut CommentTree,
    mut result: &OwnedValue,
    path: &[PathStep],
) -> Option<&'t mut CommentTree> {
    for step in path {
        match (step, result) {
            (PathStep::Key(k), OwnedValue::Object(members)) => {
                result = members.get(k.as_str())?;
                tree = tree.field_mut_or_insert(k)?;
            }
            (PathStep::Index(i), OwnedValue::Array(items)) => {
                let at = resolve_index(*i, items.len())?;
                result = &items[at];
                tree = tree.item_mut_or_fill(at, items.len())?;
            }
            _ => return None,
        }
    }
    Some(tree)
}

/// #8137: mark in `tree` each key the write created from a string the filter spells: a key its
/// path names (`.m["1"] = 5`, `.m."1" |= 5`, `setpath(["m", "1"]; 5)`, and every key a path
/// creates on its way down), and one a construction it writes spells (`.n = {"1": 5}`,
/// `.m += {"true": 1}`). yq writes such a key as a string, quoted when its plain spelling would
/// read as another type (`"1": 5`); the DOM holds a key as its text only, which on its own reads as
/// a plain key of the document (`1: a`, an integer), so the mark ([`CommentTree::mark_key_as_string`])
/// is what tells the writer it is a string. A key the node already held is the node's own and is
/// not marked (`.m["1"] = 5` over `1: a` keeps the integer key), and nor is one an integer spells
/// (`.m[1] = 5`, `.m[0x1] = 5`), which yq makes an integer key.
fn mark_string_keys(
    pristine: &OwnedValue,
    result: &OwnedValue,
    tree: &mut CommentTree,
    targets: &[WriteTarget],
    expands_keys: impl FnOnce() -> bool,
) {
    if !targets.iter().any(WriteTarget::may_create_string_key) {
        return;
    }
    let relative: Vec<(&[PathStep], &WriteTarget)> =
        targets.iter().map(|t| (t.path.as_slice(), t)).collect();
    // #8161: a key is marked over or under a held one only where its text names the node yq
    // matches it with. It does not where `pristine` holds a key the document does not: the text
    // of an alias used as a key (`*k : v`), which yq does not match, or a member a merge key
    // brings in (`<<: {1: a}`). Nor under a key written twice, whose entries share one tree. A
    // document with any alias, merge key or repeated key keeps the earlier behaviour.
    let as_before = expands_keys() || writes_a_key_twice(pristine);
    mark_written_keys(Some(pristine), result, tree, &relative, as_before);
}

/// [`mark_string_keys`] at one node: `pristine` is the node before the write (`None` for one the
/// write created or replaced), `targets` the writes still to descend, each with the steps left.
/// `as_before` says the document has an alias, a merge key or a key written twice (see
/// [`mark_string_keys`]), where only the steps that name a node by its own kind are followed.
fn mark_written_keys(
    pristine: Option<&OwnedValue>,
    result: &OwnedValue,
    tree: &mut CommentTree,
    targets: &[(&[PathStep], &WriteTarget)],
    as_before: bool,
) {
    let here = || {
        targets
            .iter()
            .filter(|(steps, t)| steps.is_empty() && t.kind == WriteKind::Set)
    };
    // A node another node of the document was copied onto (`= .j`) holds that node's keys, which
    // nothing here describes.
    if here().any(|(_, t)| t.copies && t.literal_keys.is_none()) {
        return;
    }
    let replaced =
        here().any(|(_, t)| t.fresh || t.literal_keys.as_ref().is_some_and(|keys| keys.replaces()));
    let pristine = pristine.filter(|_| !replaced);
    for (_, target) in here() {
        if let Some(keys) = &target.literal_keys {
            keys.mark(
                result,
                tree,
                pristine.filter(|_| !keys.replaces()),
                as_before,
            );
        }
    }
    let below = |matches: &dyn Fn(&PathStep) -> bool| -> Vec<(&[PathStep], &WriteTarget)> {
        targets
            .iter()
            .filter_map(|(steps, t)| match steps.split_first() {
                Some((step, rest)) if matches(step) => Some((rest, *t)),
                _ => None,
            })
            .collect()
    };
    match result {
        OwnedValue::Object(members) => {
            let held = match pristine {
                Some(OwnedValue::Object(held)) => Some(held),
                _ => None,
            };
            for (key, member) in members {
                // An integer index names the key of its text in a mapping (`.m[1]["1"] = 5`,
                // #8161). It is passed through only: the key it creates is yq's integer, so
                // `named` below does not count it.
                let child = below(&|step| match step {
                    PathStep::Key(k) => k == key,
                    PathStep::Index(n) => !as_before && n.to_string() == *key,
                    PathStep::Each => true,
                    _ => false,
                });
                if !child.iter().any(|(_, t)| t.may_create_string_key()) {
                    continue;
                }
                // A key the document held is its own, even one a `del` earlier in the pipe
                // removed: yq writes `del(.m["1"]) | .m["1"] = 5` over `1: a` as `1: 5`.
                let new = !held.is_some_and(|held| held.contains_key(key));
                let named = targets.iter().any(|(steps, t)| {
                    t.kind == WriteKind::Set
                        && matches!(steps.first(), Some(PathStep::Key(k)) if k == key)
                        && !t.spelled_keys.contains(&(t.path.len() - steps.len()))
                });
                if new && named && path_key_needs_mark(key) {
                    tree.mark_key_as_string(key);
                }
                let pristine_member = held.filter(|_| !new).and_then(|held| held.get(key));
                if let Some(child_tree) = tree.field_mut_or_insert(key) {
                    mark_written_keys(pristine_member, member, child_tree, &child, as_before);
                } // patchcov: coverage tolerate-line reason="unreachable: an object value never has an array tree, so the child is always there (#8137)"
            }
        }
        OwnedValue::Array(items) => {
            let held = match pristine {
                Some(OwnedValue::Array(held)) => Some(held),
                _ => None,
            };
            for (i, item) in items.iter().enumerate() {
                // Text that spells an integer names a slot of a sequence the document holds
                // (`.a["0"] = {"1": 5}`, #8161).
                let child = below(&|step| match step {
                    PathStep::Index(n) => resolve_index(*n, items.len()) == Some(i),
                    PathStep::Key(k) => {
                        !as_before
                            && held.is_some()
                            && plain_index(k).and_then(|n| resolve_index(n, items.len())) == Some(i)
                    }
                    PathStep::Each => true,
                    _ => false,
                });
                if !child.iter().any(|(_, t)| t.may_create_string_key()) {
                    continue;
                }
                let pristine_item = held.and_then(|held| held.get(i));
                if let Some(child_tree) = tree.item_mut_or_fill(i, items.len()) {
                    mark_written_keys(pristine_item, item, child_tree, &child, as_before);
                } // patchcov: coverage tolerate-line reason="unreachable: an array value has an array tree of its length, a silent one or a leaf, so the slot is always there (#8137)"
            }
        }
        _ => {}
    }
}

fn static_comma_key_step(expr: &Expr) -> Option<PathStep> {
    let expr = strip_parens(expr);
    if let Some((idx, text)) = Expr::spelled_int_key(expr) {
        return Some(PathStep::Spelled(idx, text.into()));
    }
    match expr {
        Expr::Literal(Literal::String(key)) => Some(PathStep::Key(key.to_string())),
        Expr::Literal(Literal::Int(idx)) => Some(PathStep::Index(*idx)),
        Expr::Literal(Literal::NumberLiteral(jq::NumberRepr::Int(idx), _)) => {
            Some(PathStep::Index(*idx))
        }
        _ => None,
    }
}

fn push_static_comma_keys(expr: &Expr, out: &mut Vec<PathStep>) -> bool {
    match strip_parens(expr) {
        Expr::Comma(items) => items.iter().all(|item| push_static_comma_keys(item, out)),
        other => {
            let Some(step) = static_comma_key_step(other) else {
                return false;
            };
            out.push(step);
            true
        }
    }
}

/// Expand a `del(...)` target into every concrete static path it names, including static
/// comma-index shapes such as `.s[0, 2]`, `.s[(0, 1), 2]`, and `.s[0, 1][0]` (#8762).
fn static_del_paths(lhs: &Expr) -> Option<Vec<Vec<PathStep>>> {
    if let Some(prefix) = del_slice_run_prefix(lhs) {
        return Some(vec![prefix]);
    }
    match lhs {
        Expr::Paren(inner) | Expr::Optional(inner) => static_del_paths(inner),
        Expr::Comma(branches) => {
            let mut all = Vec::new();
            for b in branches {
                all.extend(static_del_paths(b)?);
            }
            Some(all)
        }
        Expr::IndexExpr { target, key } => {
            let Expr::Comma(_) = strip_parens(key) else {
                let mut path = Vec::new();
                return static_path_steps_each(lhs, false, &mut path).then_some(vec![path]);
            };
            let prefixes = static_del_paths(target)?;
            let mut steps = Vec::new();
            if !push_static_comma_keys(key, &mut steps) {
                return None;
            }
            let mut all = Vec::new();
            for prefix in &prefixes {
                for step in &steps {
                    let mut p = prefix.clone();
                    p.push(step.clone());
                    all.push(p);
                }
            }
            Some(all)
        }
        Expr::Pipe(stages) => {
            let mut paths = vec![Vec::new()];
            for stage in stages {
                let tails = static_del_paths(stage)?;
                let mut next = Vec::new();
                for prefix in &paths {
                    for tail in &tails {
                        let mut p = prefix.clone();
                        p.extend(tail.iter().cloned());
                        next.push(p);
                    }
                }
                paths = next;
            }
            Some(paths)
        }
        _ => {
            let mut path = Vec::new();
            static_path_steps_each(lhs, false, &mut path).then_some(vec![path])
        }
    }
}

/// Whether `expr` addresses only the current target or a slice run of it (`.`, `.[1:]`,
/// `.[$i:]`, `. | .[1:]`) without descending into a named child slot (#8462).
fn is_root_or_slice_run(expr: &Expr) -> bool {
    match expr {
        Expr::Identity | Expr::Slice { .. } => true,
        Expr::SliceExpr { target, .. } => is_root_or_slice_run(target),
        Expr::Paren(inner) | Expr::Optional(inner) => is_root_or_slice_run(inner),
        Expr::Pipe(stages) => !stages.is_empty() && stages.iter().all(is_root_or_slice_run),
        _ => false,
    }
}

/// Whether `path` in a self-deleting `Expr::Update` names a non-root slot (`with(.x; del(.[1:]))`,
/// `with(.[0]; del(.[1:]))`), rather than a root no-op (`with(.; del(.[1:]))`,
/// `with(.[1:]; del(.))`) that leaves the root document intact (#8462).
fn is_non_root_update_del_path(path: &Expr) -> bool {
    !is_root_or_slice_run(path)
}

/// Whether an `Expr::Update` filter unconditionally self-deletes its target node in yq mode
/// (`with(.x; del(.[1:]))`, `.x |= del(.[1:])`, `with(.x; del(.))`, `with(.x; .[1:] |= del(.))`),
/// so comment and presentation reconciliation treats the update as a deletion of `path` (#8462).
///
/// Uses a strict allowlist for pipe prefixes: only identity-only stages (`.` / `(.)`) may precede
/// the self-deleting stage, so conditional or fan-out prefixes (`select(...)`, `.[]`, etc.) are
/// never misclassified as unconditional deletions.
fn is_self_deleting_update_filter(filter: &Expr) -> bool {
    fn is_identity_only(expr: &Expr) -> bool {
        match strip_parens(expr) {
            Expr::Identity => true,
            Expr::Pipe(stages) => !stages.is_empty() && stages.iter().all(is_identity_only),
            _ => false,
        }
    }
    match strip_parens(filter) {
        Expr::Builtin(Builtin::Del(path)) => is_root_or_slice_run(path),
        Expr::Pipe(stages) => {
            for stage in stages {
                if is_self_deleting_update_filter(stage) {
                    return true;
                }
                if !is_identity_only(stage) {
                    return false;
                }
            }
            false
        }
        Expr::Update { path, filter } => {
            is_root_or_slice_run(path) && is_self_deleting_update_filter(filter)
        }
        _ => false,
    }
}

/// Whether `lhs` is a navigation chain that fans out (`.d[]`, `..`) over static steps, which names no
/// one slot and so is no write target (#9187).
///
/// After a `del`, such a write still has to leave the `del`'s targets in the plan: dropping them (the
/// plan is `None` once a stage is not static) falls back to positional lockstep, and every survivor of
/// the removed slot's sequence then prints the presentation of the slot it moved into. A fanned-out
/// update or `sort_keys` rewrites the nodes it reaches in place, so it moves no slot itself.
fn lhs_is_fanout_path(lhs: &Expr) -> bool {
    fn walk(expr: &Expr, fans_out: &mut bool) -> bool {
        match expr {
            Expr::Identity | Expr::Field(_) | Expr::Index { .. } => true,
            Expr::Iterate | Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys => {
                *fans_out = true;
                true
            }
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, fans_out),
            Expr::Pipe(stages) => stages.iter().all(|s| walk(s, fans_out)),
            _ => false,
        }
    }
    let mut fans_out = false;
    walk(lhs, &mut fans_out) && fans_out
}

/// Whether `lhs` is a navigation chain that steps below a literal slice (e.g. `.s[0:1][0].y.a`,
/// not a terminal slice like `.s[0][0:]`, #8139).
fn lhs_is_slice_write_path(lhs: &Expr) -> bool {
    fn walk(expr: &Expr, seen_slice: &mut bool, step_after_slice: &mut bool) -> bool {
        match expr {
            Expr::Identity => true,
            Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => {
                if *seen_slice {
                    *step_after_slice = true;
                }
                true
            }
            Expr::Slice { .. } => {
                *seen_slice = true;
                true
            }
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, seen_slice, step_after_slice),
            Expr::Pipe(stages) => stages.iter().all(|s| walk(s, seen_slice, step_after_slice)),
            _ => false,
        }
    }
    let (mut seen_slice, mut step_after_slice) = (false, false);
    walk(lhs, &mut seen_slice, &mut step_after_slice) && seen_slice && step_after_slice
}

/// Resolve which paths `expr` writes to, or `None` when any write stage's
/// left-hand side is not a static navigation chain (#870).
///
/// `None` is not an error — it means "reconcile the way it did before
/// #870", which is still correct for every write that doesn't reshuffle
/// positions, and no worse than before for one that does.
///
/// Only expressions [`is_alias_sensitive_assign`] already accepts reach
/// here, so the pass-through arms below mirror its own allow-list exactly:
/// `.`, `select(...)`, `empty`, `debug`/`debug(msg)` rewrite nothing and
/// therefore contribute no target.
///
/// Resolving each stage's left-hand side independently — rather than
/// re-evaluating the pipe against a running document, as an earlier plan
/// for this issue proposed — is exact precisely *because* every accepted
/// path is static: `.arr[0]` denotes `["arr", 0]` whatever the document
/// holds, so no stage's resolution can depend on an earlier stage's write.
/// A path that *would* depend on the document (`.arr[(.i)] = 1`) is
/// rejected by [`static_path_steps`] instead of being resolved against a
/// document that may already be stale.
fn collect_write_targets(expr: &Expr, doc: Option<&OwnedValue>) -> Option<Vec<WriteTarget>> {
    collect_write_targets_with_aliases(expr, doc, &[])
}

/// [`collect_write_targets`] with the document's alias groups (#8548, #8762): redirects paths
/// through aliases stage by stage — rebasing the groups past each stage's `del`s and `delpaths`
/// entries — *before* [`resolve_stage_order`] aligns coordinates across stages.
fn collect_write_targets_with_aliases(
    expr: &Expr,
    doc: Option<&OwnedValue>,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> Option<Vec<WriteTarget>> {
    collect_write_targets_with_aliases_and_int_keys(expr, doc, groups, &[])
}

/// [`collect_write_targets_with_aliases`] with the document's int-keyed mapping paths (#8726):
/// drops no-op `WriteKind::Del` targets that land on an int-keyed mapping entry (which yq leaves
/// untouched) so presentation reconciliation keeps their anchors, aliases, comments, and styles.
fn collect_write_targets_with_aliases_and_int_keys(
    expr: &Expr,
    doc: Option<&OwnedValue>,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    int_keys: &[Vec<OwnedValue>],
) -> Option<Vec<WriteTarget>> {
    /// The stage of the next write: one past the last target pushed (a comma `del` pushes
    /// several targets under one stage).
    fn next_stage(out: &[WriteTarget]) -> usize {
        out.last().map_or(0, |t| t.stage + 1)
    }

    fn push(lhs: &Expr, kind: WriteKind, flags: (bool, bool), out: &mut Vec<WriteTarget>) -> bool {
        push_with_shape(lhs, kind, flags, ArrayWriteShape::None, out)
    }

    /// [`push`] for a write that carries an [`ArrayWriteShape`].
    fn push_with_shape(
        lhs: &Expr,
        kind: WriteKind,
        flags: (bool, bool),
        array_shape: ArrayWriteShape,
        out: &mut Vec<WriteTarget>,
    ) -> bool {
        let stage = next_stage(out);
        push_at(lhs, kind, flags, array_shape, stage, out)
    }

    fn push_at(
        lhs: &Expr,
        kind: WriteKind,
        (fresh, copies): (bool, bool),
        array_shape: ArrayWriteShape,
        stage: usize,
        out: &mut Vec<WriteTarget>,
    ) -> bool {
        if kind == WriteKind::Del {
            let Some(paths) = static_del_paths(lhs) else {
                return false;
            };
            for path in paths {
                out.push(WriteTarget {
                    path,
                    kind,
                    fresh,
                    copies,
                    stage,
                    array_shape: ArrayWriteShape::None,
                    literal_keys: None,
                    spelled_keys: Vec::new(),
                });
            }
            return true;
        }
        match lhs {
            Expr::Paren(inner) => push_at(inner, kind, (fresh, copies), array_shape, stage, out),
            // `(.a, .b) += "z"`, `(.a, .b) |= . + "z"` (#7070), `(.a, .b) |= [9]`,
            // `(.a, .b) |= reverse` (#7236): writes each branch's own target the same way.
            Expr::Comma(branches)
                if array_shape == ArrayWriteShape::AppendsString
                    || (kind == WriteKind::Set && (fresh || array_shape.is_reshape())) =>
            {
                branches
                    .iter()
                    .all(|b| push_at(b, kind, (fresh, copies), array_shape.clone(), stage, out))
            }
            _ => {
                let mut path = Vec::new();
                // #7236: a write of a closed literal or exact sequence reshape reaches every
                // member `.[]` yields. Nothing else is read through `.[]` here.
                let each = kind == WriteKind::Set && (fresh || array_shape.is_reshape());
                if !static_path_steps_each(lhs, each, &mut path) {
                    // #8139: a write stepping below a slice either stays in the copy or redirects
                    // through an alias/merge member onto its anchor, without renumbering container
                    // slots; when an earlier static target (such as `del(.s[0])`) is already in
                    // `out`, accept the slice write as zero static targets instead of discarding
                    // the earlier targets, while standalone slice writes stay `None` (#870, #8461).
                    return !out.is_empty()
                        && (lhs_is_slice_write_path(lhs)
                            || (out.iter().all(|t| t.kind == WriteKind::Del)
                                && lhs_is_fanout_path(lhs)));
                }
                out.push(WriteTarget {
                    path,
                    kind,
                    fresh,
                    copies,
                    stage,
                    array_shape,
                    literal_keys: None,
                    spelled_keys: Vec::new(),
                });
                true
            }
        }
    }

    fn walk<'e>(expr: &'e Expr, scope: &mut DefScope<'e>, out: &mut Vec<WriteTarget>) -> bool {
        match expr {
            // Only `=` and `|=` can be proved to write a constructed value, and only with a
            // closed-literal right side: a compound assign's operator reads the node already
            // there, so its result is never wholly fresh. `|=` with a closed literal reads
            // nothing from the node (#4113), and yq treats `.a |= {"k": 3}` and
            // `.a = {"k": 3}` alike (verified against v4.53.3 for object, array and scalar
            // literals). `fresh` does not change how a kind change treats an alias mark, which
            // looks only at whether the position is a write target. An `=` whose right side is
            // not closed is a `copies` write: the node it copies brings its presentation.
            Expr::Assign { path, value } => {
                let closed = is_closed_literal(value) || builds_bool(value);
                // `.a = .a + ...`, `.a = .a * ...`, `.a = (.a + ...) + ...`: grows or extends the
                // target itself rather than copying another node onto it, so an empty flow `[]` /
                // `{}` becomes block-styled (`grown`, #7070). A bare self-assign (`.a = .a`) also
                // leaves the target's own node (and any `<<` merge record) intact (#9491).
                let self_merge =
                    strip_parens(value) == strip_parens(path) || is_self_merge_assign(path, value);
                // `.a = .a + "z"`: the right side reads the same path and adds a string literal.
                let array_shape = if matches!(
                    strip_parens(value),
                    Expr::Arithmetic { op: ArithOp::Add, left, right, .. }
                        if strip_parens(left) == strip_parens(path) && is_string_literal(right)
                ) {
                    ArrayWriteShape::AppendsString
                } else {
                    ArrayWriteShape::of_self_reshape(path, value)
                };
                let before = out.len();
                let copies = !closed && !self_merge && !array_shape.is_reshape();
                push_with_shape(path, WriteKind::Set, (closed, copies), array_shape, out)
                    && attach_literal_keys(&mut out[before..], value, KeyWrite::Replace)
            }
            Expr::Update { path, filter } => {
                // #8462: `with(.x; del(.[1:]))` / `.x |= del(.[1:])` deletes `path` itself; a
                // root-only target (`with(.; del(.[1:]))`, `with(.[1:]; del(.))`) is a no-op that
                // leaves the root document intact.
                if is_self_deleting_update_filter(filter) {
                    return if is_non_root_update_del_path(path) {
                        push(path, WriteKind::Del, (false, false), out)
                    } else {
                        true
                    };
                }
                // Bare `|= reverse` (#8770), `|= .[S:E]` (#2511) or `.a |= . + "z"` (#7070).
                let array_shape = match strip_parens(filter) {
                    Expr::Arithmetic {
                        op: ArithOp::Add,
                        left,
                        right,
                        ..
                    } if matches!(strip_parens(left), Expr::Identity)
                        && is_string_literal(right) =>
                    {
                        ArrayWriteShape::AppendsString
                    }
                    _ => match ArrayWriteShape::of_reshape(filter) {
                        ArrayWriteShape::None if matches!(strip_parens(filter), Expr::Pipe(s) if s.iter().any(is_closed_literal)) => {
                            ArrayWriteShape::PipeLiteral
                        }
                        shape => shape,
                    },
                };
                let before = out.len();
                push_with_shape(
                    path,
                    WriteKind::Set,
                    (update_replaces_with_literal(filter), false),
                    array_shape,
                    out,
                ) && attach_literal_keys(&mut out[before..], filter, KeyWrite::Replace)
            }
            Expr::CompoundAssign { path, op, value } => {
                // `.a += "z"`.
                let array_shape = if matches!(op, AssignOp::Add) && is_string_literal(value) {
                    ArrayWriteShape::AppendsString
                } else {
                    ArrayWriteShape::None
                };
                let before = out.len();
                push_with_shape(path, WriteKind::Set, (false, false), array_shape, out)
                    && attach_literal_keys(&mut out[before..], value, KeyWrite::of_compound(op))
            }
            Expr::AlternativeAssign { path, .. } => push(path, WriteKind::Set, (false, false), out),
            Expr::Builtin(Builtin::Del(inner)) => push(inner, WriteKind::Del, (false, false), out),
            // #2855: `sort_keys(f)` is a write (reorders `f`'s own mapping
            // entries in place) exactly like `|=`'s -- same `WriteKind::Set`,
            // never fresh, since it only reorders what's already there. A
            // bare `sort_keys`/`sort_keys()` (no path at all) never reaches
            // a write; it always raises at evaluation, so it's treated the
            // same as `Expr::Identity` above -- no target, but not a reason
            // to give up on the whole expression's write analysis either.
            Expr::Builtin(Builtin::SortKeys(Some(path))) => {
                push(path, WriteKind::Set, (false, false), out)
            }
            Expr::Builtin(Builtin::SortKeys(None)) => true,
            // `setpath(["a", 0]; v)` / `delpaths([["a", 0]])` name their
            // paths as array literals (#1351 made both alias-sensitive, so
            // they reach this walk). Only a literal path list is static; a
            // computed one gives up the whole expression, as a computed
            // `.[(.i)]` does above.
            Expr::Builtin(Builtin::SetPath(path, value)) => {
                let mut steps = Vec::new();
                if !literal_path_steps(path, &mut steps) {
                    return false;
                }
                out.push(WriteTarget {
                    path: steps,
                    kind: WriteKind::Set,
                    fresh: is_closed_literal(value),
                    copies: !is_closed_literal(value),
                    stage: next_stage(out),
                    array_shape: ArrayWriteShape::None,
                    literal_keys: LiteralKeys::of(value, KeyWrite::Replace),
                    spelled_keys: Vec::new(),
                });
                true
            }
            // yq applies `delpaths` sequentially — each entry sees the document the earlier ones
            // left behind — which is identical to a pipe of single-path `del` stages (#8762).
            // `resolve_stage_order` aligns those sequential stages against the pristine document,
            // so `delpaths([["s",0],["x",0]])` and `delpaths([["s",0],["s",2]])` keep every
            // surviving node's anchor, alias and comment instead of falling back to positional
            // lockstep.
            Expr::Builtin(Builtin::DelPaths(paths)) => {
                let Expr::Array(inner) = paths.as_ref() else {
                    return false;
                };
                let items = array_literal_items(inner);
                for item in items {
                    let mut steps = Vec::new();
                    if !literal_path_steps(item, &mut steps) || steps.is_empty() {
                        return false;
                    }
                    out.push(WriteTarget {
                        path: steps,
                        kind: WriteKind::Del,
                        fresh: false,
                        copies: false,
                        stage: next_stage(out),
                        array_shape: ArrayWriteShape::None,
                        literal_keys: None,
                        spelled_keys: Vec::new(),
                    });
                }
                true
            }
            Expr::Identity
            | Expr::Builtin(
                Builtin::Select(_) | Builtin::Empty | Builtin::Debug | Builtin::DebugMsg(_),
            ) => true,
            Expr::MetaAssign { slot, .. } if *slot != MetaSlot::KeyName => true,
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, scope, out),
            Expr::Shared(inner) => walk(inner, scope, out),
            Expr::Pipe(stages) => stages.iter().all(|s| walk(s, scope, out)),
            // #2091: exactly the wrappers `is_alias_sensitive_assign`
            // follows. When the gate accepted a wrapped write and this walk
            // did not, `write_targets` came back empty and
            // `reconcile_presentation` silently fell back to the positional
            // lockstep -- turning "no comments on a wrapped write" into "the
            // *wrong* comments", which `-i` then writes to disk.
            // `1 as $v | del(.arr[0])` is real yq syntax and printed
            // `- 2 # one` where yq prints `- 2 # two`.
            Expr::As { body, .. } | Expr::AsPattern { body, .. } => walk(body, scope, out),
            Expr::YqAsWithOuter(b) => walk(&b.body, scope, out),
            Expr::FuncDef {
                name,
                params,
                body,
                then,
                ..
            } => {
                let def = jq::VisibleDef {
                    name,
                    arity: params.len(),
                    body,
                    outer: scope.depth(),
                };
                scope.with_def(def, |scope| walk(then, scope, out))
            }
            // `memoize: false` -- unlike the two boolean predicates, this
            // walk's answer is not only its `bool` but the targets it
            // appended, and a cached `true` would skip appending them the
            // second time.
            Expr::FuncCall { name, args, .. } => {
                scope.resolve(name, args.len()).is_some_and(|def| {
                    scope.in_def_body(def, false, |scope| walk(def.body, scope, out))
                })
            }
            Expr::DefCall { def, args, .. } => {
                args.is_empty() && {
                    let bound = jq::bound_def(def, scope.depth());
                    scope.in_def_body(bound, false, |scope| walk(&def.body, scope, out))
                }
            }
            _ => false,
        }
    }

    let mut out = Vec::new();
    if !walk(expr, &mut DefScope::default(), &mut out) {
        return None;
    }
    resolve_spelled_steps(&mut out, doc);
    if out.iter().any(renumbers_array) && (out.len() > 1 || !groups.is_empty()) {
        resolve_negative_steps(&mut out, doc, groups);
    }
    if !groups.is_empty() || !int_keys.is_empty() {
        out = redirect_targets_through_aliases(out, groups, int_keys);
    }
    resolve_stage_order(out)
}

/// Turn every [`PathStep::Spelled`] of `targets` into the step it names in `doc`, the document the
/// first write reads (#7999): the key of its text where the node it indexes is a mapping, the slot
/// of its value anywhere else (a sequence, or a `null` or absent node, which the write makes a
/// sequence, as in yq).
///
/// Where `doc` cannot say which node the step indexes, it is the slot of its value, the integer
/// index the parser folded such a key to before #7999: with no document, after a `.[]` (whose
/// members may differ in kind), or under a node an earlier stage wrote at or above, or renumbered
/// by removing a slot of a sequence above it. That is right on a sequence and, on a mapping, a
/// target the reconcile does not find, as it always was; the write itself names the key.
fn resolve_spelled_steps(targets: &mut [WriteTarget], doc: Option<&OwnedValue>) {
    for i in 0..targets.len() {
        for p in 0..targets[i].path.len() {
            let (is_spelled, idx, text) = match &targets[i].path[p] {
                PathStep::Spelled(idx, text) => (true, *idx, text.clone()),
                // #4404, #8726, #8762: yq reads a string spelling an integer (`"0"`, `"-1"`,
                // `"0x0"`) as an array index whenever it lands on a sequence.
                PathStep::Key(text) => {
                    let Some(idx) = jq::yq_parse_int64(text) else {
                        continue;
                    };
                    (false, idx, text.clone())
                }
                _ => continue,
            };
            let container = &targets[i].path[..p];
            let leads = |steps: &[PathStep]| {
                steps.len() <= container.len()
                    && steps
                        .iter()
                        .zip(container)
                        .all(|(a, b)| a == b || *a == PathStep::Each)
            };
            let stage = targets[i].stage;
            let moved = targets[..i].iter().filter(|u| u.stage < stage).any(|u| {
                leads(&u.path)
                    || (renumbers_array(u)
                        && u.path.len() <= container.len()
                        && leads(&u.path[..u.path.len() - 1]))
            });
            let known = doc.filter(|_| !moved && !container.contains(&PathStep::Each));
            let resolved = known.and_then(|doc| read_owned_at(doc, container));
            let step = if is_spelled {
                match resolved {
                    Some(OwnedValue::Object(_)) => {
                        targets[i].spelled_keys.push(p);
                        PathStep::Key(text)
                    }
                    _ => PathStep::Index(idx),
                }
            } else if matches!(resolved, Some(OwnedValue::Array(_))) {
                PathStep::Index(idx)
            } else {
                continue;
            };
            targets[i].path[p] = step;
        }
    }
}

fn path_steps_as_values(path: &[PathStep]) -> Option<Vec<OwnedValue>> {
    path.iter()
        .map(|step| match step {
            PathStep::Key(name) => Some(OwnedValue::String(name.clone().into())),
            PathStep::Index(slot) => Some(OwnedValue::Int(*slot)),
            PathStep::Each | PathStep::Spelled(..) => None,
        })
        .collect()
}

fn owned_values_as_path_steps(values: &[OwnedValue]) -> Option<Vec<PathStep>> {
    values
        .iter()
        .map(|value| match value {
            OwnedValue::String(name) => Some(PathStep::Key(name.to_string())),
            OwnedValue::Int(slot) => Some(PathStep::Index(*slot)),
            _ => None,
        })
        .collect()
}

/// Redirect a path through `live_groups` up to `hops` times. When `include_full` is `false`, only
/// strict prefixes are redirected (descending *through* an alias moves onto the anchor, while
/// ending *at* the alias stays on the alias). When `include_full` is `true`, the full path itself
/// is also canonicalized onto its anchor (used when inspecting a container node before descending
/// into a child step).
fn redirect_path_with_live_groups(
    path: &[PathStep],
    live_groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    invalidated_arrays: &[Vec<OwnedValue>],
    hops: usize,
    include_full: bool,
) -> Vec<PathStep> {
    let mut out = path.to_vec();
    if live_groups.is_empty() || out.is_empty() {
        return out;
    }
    'hops: for _ in 0..hops {
        let Some(values) = path_steps_as_values(&out) else {
            break;
        };
        let max_cut = if include_full {
            values.len()
        } else {
            values.len().saturating_sub(1)
        };
        for cut in 1..=max_cut {
            let Some((anchor, _)) = live_groups
                .iter()
                .find(|(_, aliases)| aliases.iter().any(|a| a[..] == values[..cut]))
            else {
                continue;
            };
            if invalidated_arrays
                .iter()
                .any(|array| cut >= array.len() && values[..array.len()] == array[..])
            {
                break 'hops;
            }
            let Some(head) = owned_values_as_path_steps(anchor) else {
                break 'hops;
            };
            out.splice(..cut, head);
            continue 'hops;
        }
        break;
    }
    out
}

/// Advance `live_groups` and `invalidated_arrays` past one stage's rebinds and deletions
/// (#8762, #8834). Each op carries `(path, kind, replaces_subtree)`, where `replaces_subtree` is
/// true for a closed-literal `Set` (`fresh == true`) that destroys any anchors or aliases strictly
/// nested under `path`.
///
/// Returns `(old_def_pre_stage, surviving_aliases_pre_stage)` for any group whose anchor
/// declaration (`def`) was deleted or destroyed by this stage so [`StageArrayTracker`] can
/// transfer tracked lengths or invalidate surviving aliases.
fn advance_live_groups(
    stage_ops: &[(&[PathStep], WriteKind, bool)],
    live_groups: &mut Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)>,
    invalidated_arrays: &mut Vec<Vec<OwnedValue>>,
) -> Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)> {
    let mut orphaned_groups: Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)> = Vec::new();
    if live_groups.is_empty() {
        return orphaned_groups;
    }
    let mut removed_keys: Vec<(Vec<OwnedValue>, String)> = Vec::new();
    let mut array_mentions: Vec<(Vec<OwnedValue>, Vec<usize>)> = Vec::new();
    for &(path, kind, replaces_subtree) in stage_ops {
        let Some(values) = path_steps_as_values(path) else {
            continue;
        };
        match kind {
            WriteKind::Set => {
                if replaces_subtree {
                    // A closed-literal `Set` replaces the subtree at `values`: an anchor strictly
                    // inside `values` is destroyed (orphaning surviving aliases outside `values`),
                    // while an anchor *at* `values` itself keeps `&name` (`.a = [1, 2]`). Any
                    // alias at or under `values` is detached.
                    let mut kept = Vec::with_capacity(live_groups.len());
                    for (def, mut aliases) in std::mem::take(live_groups) {
                        if def.len() > values.len() && def.starts_with(&values) {
                            let survivors: Vec<Vec<OwnedValue>> = aliases
                                .into_iter()
                                .filter(|a| !a.starts_with(&values))
                                .collect();
                            if !survivors.is_empty() {
                                orphaned_groups.push((def, survivors));
                            }
                            continue;
                        }
                        aliases.retain(|a| !a.starts_with(&values));
                        if !aliases.is_empty() {
                            kept.push((def, aliases));
                        }
                    }
                    *live_groups = kept;
                } else {
                    // Rebinding an alias position detaches it for later stages.
                    for (_, aliases) in live_groups.iter_mut() {
                        aliases.retain(|a| a[..] != values[..]);
                    }
                    live_groups.retain(|(_, aliases)| !aliases.is_empty());
                }
            }
            WriteKind::Del => {
                let Some((last, parent)) = values.split_last() else {
                    live_groups.clear();
                    break;
                };
                match last {
                    OwnedValue::String(key) => {
                        removed_keys.push((parent.to_vec(), key.to_string()));
                    }
                    OwnedValue::Int(slot) if *slot < 0 => {
                        let parent_vec = parent.to_vec();
                        if !invalidated_arrays.contains(&parent_vec) {
                            invalidated_arrays.push(parent_vec);
                        }
                    }
                    OwnedValue::Int(slot) => {
                        let slot = *slot as usize;
                        match array_mentions.iter_mut().find(|(a, _)| a[..] == parent[..]) {
                            Some((_, slots)) => slots.push(slot),
                            None => array_mentions.push((parent.to_vec(), vec![slot])),
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if removed_keys.is_empty() && array_mentions.is_empty() {
        return orphaned_groups;
    }
    let array_removals: Vec<(Vec<OwnedValue>, Vec<usize>)> = array_mentions
        .into_iter()
        .map(|(array, slots)| (array, effective_removals(&slots)))
        .collect();
    let rebase_one = |path: &[OwnedValue]| -> Option<Vec<OwnedValue>> {
        let mut out = path.to_vec();
        for (container, key) in &removed_keys {
            if path.len() > container.len() && path[..container.len()] == container[..] {
                if let OwnedValue::String(k) = &path[container.len()] {
                    if k.as_str() == key {
                        return None;
                    }
                }
            }
        }
        for (container, removed) in &array_removals {
            if path.len() > container.len() && path[..container.len()] == container[..] {
                if let OwnedValue::Int(slot) = &path[container.len()] {
                    let Ok(slot_u) = usize::try_from(*slot) else {
                        continue;
                    };
                    if removed.binary_search(&slot_u).is_ok() {
                        return None;
                    }
                    let shift = removed.partition_point(|&r| r < slot_u);
                    if shift > 0 {
                        out[container.len()] = OwnedValue::Int((slot_u - shift) as i64);
                    }
                }
            }
        }
        Some(out)
    };
    *live_groups = std::mem::take(live_groups)
        .into_iter()
        .filter_map(|(def, aliases)| {
            let Some(new_def) = rebase_one(&def) else {
                let survivors: Vec<Vec<OwnedValue>> = aliases
                    .into_iter()
                    .filter(|a| rebase_one(a).is_some())
                    .collect();
                if !survivors.is_empty() {
                    orphaned_groups.push((def, survivors));
                }
                return None;
            };
            let new_aliases: Vec<Vec<OwnedValue>> =
                aliases.into_iter().filter_map(|a| rebase_one(&a)).collect();
            (!new_aliases.is_empty()).then_some((new_def, new_aliases))
        })
        .collect();
    orphaned_groups
}

/// Tracks stage-by-stage array lengths, deletions, and structural invalidations against a pristine
/// document `doc` (#8834), so multi-stage negative indices and pre-`del` assignments resolve
/// against the container sizes each stage actually sees.
struct StageArrayTracker<'v> {
    doc: &'v OwnedValue,
    /// Completed stages' array removals in each stage's coordinates (after strict-prefix alias
    /// redirection), sorted shallowest array first.
    prev_dels: Vec<Vec<StageRemovals>>,
    /// Number of slots removed so far from each array, keyed by its pristine path.
    removed_count: HashMap<Vec<PathStep>, usize>,
    /// Pristine paths whose length or structure can no longer be trusted from `doc` alone
    /// (replaced by a `Set`, padded past the end, deleted by a non-array/slice `Del`, or
    /// invalidated by an unmodelled stage). An empty path invalidates every container.
    invalidated: Vec<Vec<PathStep>>,
    live_groups: Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)>,
    invalidated_alias_arrays: Vec<Vec<OwnedValue>>,
    hops: usize,
}

impl<'v> StageArrayTracker<'v> {
    fn new(doc: &'v OwnedValue, groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)]) -> Self {
        let hops = groups
            .iter()
            .map(|(_, aliases)| aliases.len())
            .sum::<usize>()
            + 1;
        Self {
            doc,
            prev_dels: Vec::new(),
            removed_count: HashMap::new(),
            invalidated: Vec::new(),
            live_groups: groups.to_vec(),
            invalidated_alias_arrays: Vec::new(),
            hops,
        }
    }

    fn to_pristine(&self, cur_path: &[PathStep]) -> Option<Vec<PathStep>> {
        let mut path = cur_path.to_vec();
        for stage in self.prev_dels.iter().rev() {
            match shift_through_stage(&path, stage, true) {
                Shifted::Path(shifted) => path = shifted,
                Shifted::Removed | Shifted::Unknown => return None,
            }
        }
        Some(path)
    }

    fn is_invalidated(&self, pristine_path: &[PathStep]) -> bool {
        self.invalidated
            .iter()
            .any(|inv| pristine_path.starts_with(inv))
    }

    fn invalidate_pristine(&mut self, path: Vec<PathStep>) {
        if !self.invalidated.iter().any(|inv| path.starts_with(inv)) {
            self.invalidated.push(path);
        }
    }

    fn invalidate_all(&mut self) {
        self.invalidated.clear();
        self.invalidated.push(Vec::new());
    }

    /// Look up the pristine path, pristine node, and current array length (when the node is an
    /// array) for a container `cur_path` in the current stage's coordinates. Returns `None` if the
    /// container was invalidated, deleted, or does not exist in `doc`.
    fn current_node_and_len(
        &self,
        cur_path: &[PathStep],
    ) -> Option<(Vec<PathStep>, &'v OwnedValue, Option<usize>)> {
        // Check invalidation on the unredirected path BEFORE redirecting through `live_groups`
        // (#8834): if an ancestor container holding `*a` was overwritten (`.s = [[99], [88]]`
        // over `s: [5, *a]`), we must not jump out of invalidated `.s` onto `&a`.
        if let Some(raw_pristine) = self.to_pristine(cur_path) {
            if self.is_invalidated(&raw_pristine) {
                return None;
            }
        }
        let canon = redirect_path_with_live_groups(
            cur_path,
            &self.live_groups,
            &self.invalidated_alias_arrays,
            self.hops,
            true,
        );
        let pristine_path = self.to_pristine(&canon)?;
        if self.is_invalidated(&pristine_path) {
            return None;
        }
        let node = read_owned_at(self.doc, &pristine_path)?;
        let len = match node {
            OwnedValue::Array(items) => {
                let gone = self.removed_count.get(&pristine_path).copied().unwrap_or(0);
                Some(items.len().saturating_sub(gone))
            }
            _ => None,
        };
        Some((pristine_path, node, len))
    }

    /// Advance the tracker past one stage's already-resolved writes and deletions, returning the
    /// stage's array removals (shallowest array first) in that stage's coordinates.
    fn apply_stage(
        &mut self,
        stage_ops: &[(Vec<PathStep>, WriteKind, bool)],
    ) -> Vec<StageRemovals> {
        let redirected: Vec<(Vec<PathStep>, WriteKind, bool)> = stage_ops
            .iter()
            .map(|(path, kind, replaces_subtree)| {
                (
                    redirect_path_with_live_groups(
                        path,
                        &self.live_groups,
                        &self.invalidated_alias_arrays,
                        self.hops,
                        false,
                    ),
                    *kind,
                    *replaces_subtree,
                )
            })
            .collect();

        let mut array_mentions: Vec<(Vec<PathStep>, Vec<i64>)> = Vec::new();
        let mut pending_invalidations: Vec<Vec<PathStep>> = Vec::new();
        // Subset of `pending_invalidations` that came from length-changing mutations (`Set`,
        // negative `Del`, OOB padding), not plain whole-key deletion (`del(.a)`), so orphaned
        // aliases can inherit exact `removed_count` when their anchor was only deleted (#8834).
        let mut length_invalidations: Vec<Vec<PathStep>> = Vec::new();

        for (path, kind, _) in &redirected {
            match kind {
                WriteKind::Set => {
                    let prefix_len = path
                        .iter()
                        .position(|step| matches!(step, PathStep::Each))
                        .unwrap_or(path.len());
                    let prefix = &path[..prefix_len];
                    // An in-bounds element write leaves parent array lengths intact; writing past
                    // the end pads the parent array, invalidating its length for later stages.
                    for (p, step) in prefix.iter().enumerate() {
                        if let PathStep::Index(idx) = step {
                            if *idx >= 0 {
                                if let Some((pristine_parent, _, Some(cur_len))) =
                                    self.current_node_and_len(&prefix[..p])
                                {
                                    if resolve_index(*idx, cur_len).is_none() {
                                        length_invalidations.push(pristine_parent.clone());
                                        pending_invalidations.push(pristine_parent);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(pristine) = self.to_pristine(prefix) {
                        length_invalidations.push(pristine.clone());
                        pending_invalidations.push(pristine);
                    }
                }
                WriteKind::Del => {
                    let has_each = path.iter().any(|step| matches!(step, PathStep::Each));
                    if !has_each {
                        if let Some((PathStep::Index(slot), array)) = path.split_last() {
                            if *slot >= 0 {
                                match array_mentions
                                    .iter_mut()
                                    .find(|(a, _)| a.as_slice() == array)
                                {
                                    Some((_, mentions)) => mentions.push(*slot),
                                    None => array_mentions.push((array.to_vec(), vec![*slot])),
                                }
                                continue;
                            }
                            let canon = redirect_path_with_live_groups(
                                array,
                                &self.live_groups,
                                &self.invalidated_alias_arrays,
                                self.hops,
                                true,
                            );
                            if let Some(pristine) = self.to_pristine(&canon) {
                                length_invalidations.push(pristine.clone());
                                pending_invalidations.push(pristine);
                            } else {
                                length_invalidations.push(Vec::new());
                                pending_invalidations.push(Vec::new());
                            }
                            continue;
                        }
                    }
                    let prefix_len = path
                        .iter()
                        .position(|step| matches!(step, PathStep::Each))
                        .unwrap_or(path.len());
                    let prefix = &path[..prefix_len];
                    if let Some(pristine) = self.to_pristine(prefix) {
                        pending_invalidations.push(pristine);
                    } else {
                        length_invalidations.push(Vec::new());
                        pending_invalidations.push(Vec::new());
                    }
                }
            }
        }

        array_mentions.sort_by_key(|(array, _)| array.len());
        let mut stage_removals: Vec<StageRemovals> = Vec::new();
        for (array, mentions) in array_mentions {
            let effective = effective_removals(&mentions);
            if let Some((pristine_array, _, Some(cur_len))) = self.current_node_and_len(&array) {
                // Deleting an out-of-bounds positive index pads the sequence in yq (`del(.s[99])`),
                // invalidating its length for later negative indices.
                if mentions
                    .iter()
                    .any(|&m| usize::try_from(m).is_ok_and(|u| u >= cur_len))
                {
                    length_invalidations.push(pristine_array.clone());
                    pending_invalidations.push(pristine_array.clone());
                }
                let actual: Vec<i64> = effective
                    .into_iter()
                    .filter(|&r| usize::try_from(r).is_ok_and(|u| u < cur_len))
                    .collect();
                if !actual.is_empty() {
                    *self.removed_count.entry(pristine_array).or_insert(0) += actual.len();
                    stage_removals.push((array, actual));
                }
            } else if !effective.is_empty() {
                stage_removals.push((array, effective));
            }
        }

        let op_refs: Vec<(&[PathStep], WriteKind, bool)> = redirected
            .iter()
            .map(|(p, k, f)| (p.as_slice(), *k, *f))
            .collect();
        let orphaned_groups = advance_live_groups(
            &op_refs,
            &mut self.live_groups,
            &mut self.invalidated_alias_arrays,
        );
        // When an anchor declaration is deleted while aliases survive, transfer the anchor's
        // tracked `removed_count` / subtree invalidations to a single surviving alias (or
        // invalidate when multiple aliases remain or the anchor's own length was already
        // invalidated) so later negative indices neither read stale pristine length nor force an
        // unnecessary positional fallback (#8834).
        for (def_vals, aliases_vals) in orphaned_groups {
            let def_pristine =
                owned_values_as_path_steps(&def_vals).and_then(|steps| self.to_pristine(&steps));
            let def_len_known = def_pristine.as_ref().is_some_and(|dp| {
                !self.is_invalidated(dp)
                    && !length_invalidations.iter().any(|inv| dp.starts_with(inv))
            });
            if def_len_known && aliases_vals.len() == 1 {
                let dp = def_pristine.unwrap();
                if let Some(alias_pristine) = owned_values_as_path_steps(&aliases_vals[0])
                    .and_then(|steps| self.to_pristine(&steps))
                {
                    let copied_counts: Vec<(Vec<PathStep>, usize)> = self
                        .removed_count
                        .iter()
                        .filter(|(k, _)| k.starts_with(&dp))
                        .map(|(k, &c)| {
                            let mut dst = alias_pristine.clone();
                            dst.extend_from_slice(&k[dp.len()..]);
                            (dst, c)
                        })
                        .collect();
                    for (dst, c) in copied_counts {
                        self.removed_count.insert(dst, c);
                    }
                    let copied_invs: Vec<Vec<PathStep>> = self
                        .invalidated
                        .iter()
                        .chain(length_invalidations.iter())
                        .filter(|inv| inv.starts_with(&dp))
                        .map(|inv| {
                            let mut dst = alias_pristine.clone();
                            dst.extend_from_slice(&inv[dp.len()..]);
                            dst
                        })
                        .collect();
                    pending_invalidations.extend(copied_invs);
                    continue;
                }
            }
            for alias_vals in aliases_vals {
                if let Some(alias_steps) = owned_values_as_path_steps(&alias_vals) {
                    if let Some(pristine_alias) = self.to_pristine(&alias_steps) {
                        pending_invalidations.push(pristine_alias);
                    } else {
                        pending_invalidations.push(Vec::new());
                    }
                }
            }
        }

        for inv in pending_invalidations {
            self.invalidate_pristine(inv);
        }
        if !stage_removals.is_empty() {
            self.prev_dels.push(stage_removals.clone());
        }
        stage_removals
    }
}

/// Turn the negative indexes of `targets` into the slots they name (#8481, #8834):
/// [`resolve_stage_order`] compares and shifts slots, which an index counted from the end does
/// not name.
///
/// Walks stages in execution order using [`StageArrayTracker`], tracking array lengths across
/// earlier `del` / `delpaths` stages (including nested arrays and alias-linked inner deletions)
/// and declining cleanly when an earlier write invalidated or padded a container.
///
/// All of them or none, since [`resolve_stage_order`] compares paths step by step, and `.s[-1]`
/// resolved in one path would no longer match `.s[-1]` left in another. Nor where any path indexes
/// past the end of a sequence, which pads it, so that a negative index after it counts from the
/// longer one.
fn resolve_negative_steps(
    targets: &mut [WriteTarget],
    doc: Option<&OwnedValue>,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) {
    let Some(doc) = doc else {
        return;
    };
    let has_negative = targets.iter().any(|t| {
        t.path
            .iter()
            .any(|step| matches!(step, PathStep::Index(idx) if *idx < 0))
    });
    if !has_negative {
        return;
    }

    let mut tracker = StageArrayTracker::new(doc, groups);
    let mut working: Vec<Vec<PathStep>> = targets.iter().map(|t| t.path.clone()).collect();
    let mut slots: Vec<(usize, usize, i64)> = Vec::new();

    let mut start = 0;
    while start < targets.len() {
        let stage = targets[start].stage;
        let mut end = start + 1;
        while end < targets.len() && targets[end].stage == stage {
            end += 1;
        }

        for (offset, path) in working[start..end].iter_mut().enumerate() {
            let i = start + offset;
            for p in 0..path.len() {
                if matches!(path[p], PathStep::Each) {
                    if path[p + 1..]
                        .iter()
                        .any(|step| matches!(step, PathStep::Index(idx) if *idx < 0))
                    {
                        return;
                    }
                    break;
                }
                let &PathStep::Index(idx) = &path[p] else {
                    continue;
                };
                let cur_len = tracker
                    .current_node_and_len(&path[..p])
                    .and_then(|(_, _, len)| len);
                if idx >= 0 {
                    if cur_len.is_some_and(|len| resolve_index(idx, len).is_none()) {
                        return;
                    }
                    continue;
                }
                let Some(slot) = cur_len.and_then(|len| resolve_index(idx, len)) else {
                    return;
                };
                path[p] = PathStep::Index(slot as i64);
                slots.push((i, p, slot as i64));
            }
        }

        let stage_ops: Vec<(Vec<PathStep>, WriteKind, bool)> = working[start..end]
            .iter()
            .zip(&targets[start..end])
            .map(|(path, target)| (path.clone(), target.kind, target.fresh))
            .collect();
        tracker.apply_stage(&stage_ops);
        start = end;
    }

    for (i, p, slot) in slots {
        targets[i].path[p] = PathStep::Index(slot);
    }
}

/// Whether `target` removes an array slot, renumbering the ones after it.
fn renumbers_array(target: &WriteTarget) -> bool {
    target.kind == WriteKind::Del && matches!(target.path.last(), Some(PathStep::Index(_)))
}

/// What one stage's `del`s did to a path, from [`shift_through_stage`].
enum Shifted {
    /// The path, in the other side's coordinates.
    Path(Vec<PathStep>),
    /// The node the path names was removed by the stage.
    Removed,
    /// A negative index follows a renumbered array, and what it names depends on a length this
    /// walk does not know.
    Unknown,
}

/// The slots one stage removed from one array: the array's path, and the removed indices
/// ascending.
type StageRemovals = (Vec<PathStep>, Vec<i64>);

/// Carry `path` across one stage of `del`s. Forward, `path` is read before the stage and comes
/// back as it reads after it (or [`Shifted::Removed`] if the stage removed the node); backward,
/// the reverse. A stage's removals act together, as `del(.arr[0], .arr[2])` does, and each names
/// its array as it was before the stage. So forward each is matched against the path as given;
/// backward against the path restored so far, which needs `stage` ordered shallowest array first.
fn shift_through_stage(path: &[PathStep], stage: &[StageRemovals], backward: bool) -> Shifted {
    let mut shifted = path.to_vec();
    for (array, removed) in stage {
        let before = if backward { &shifted[..] } else { path };
        if path.len() <= array.len() || before[..array.len()] != **array {
            continue;
        }
        let PathStep::Index(slot) = &path[array.len()] else {
            continue;
        };
        match shift_slot(*slot, removed, backward) {
            Ok(moved) => shifted[array.len()] = PathStep::Index(moved),
            Err(gone) => return gone,
        }
    }
    Shifted::Path(shifted)
}

/// Carry one slot of an array across the removal of the slots `removed`, which ascend: see
/// [`shift_through_stage`].
fn shift_slot(slot: i64, removed: &[i64], backward: bool) -> Result<i64, Shifted> {
    if slot < 0 {
        return Err(Shifted::Unknown);
    }
    if backward {
        return Ok(slot_before_removals(slot, removed));
    }
    match removed.binary_search(&slot) {
        Ok(_) => Err(Shifted::Removed),
        Err(before) => Ok(slot - before as i64),
    }
}

/// The slot that became `slot` when the slots `removed`, which ascend, went: one further for each of
/// them at or before it.
fn slot_before_removals(slot: i64, removed: &[i64]) -> i64 {
    // `removed[i] - i` is what `removed[i]` had become by its own turn, and never falls.
    let (mut from, mut to) = (0, removed.len());
    while from < to {
        let mid = from + (to - from) / 2;
        if removed[mid] - mid as i64 <= slot {
            from = mid + 1;
        } else {
            to = mid;
        }
    }
    slot + from as i64
}

/// [`StageRemovals`] of one stage by array, for a stage that removes from many.
type RemovalsByArray = HashMap<Vec<PathStep>, Vec<i64>>;

/// [`shift_through_stage`] with the stage's arrays looked up by each prefix of `path`, shortest
/// first, and not walked through for each path.
fn shift_through_arrays(path: &[PathStep], stage: &RemovalsByArray, backward: bool) -> Shifted {
    let mut shifted = path.to_vec();
    for (depth, step) in path.iter().enumerate() {
        let PathStep::Index(slot) = step else {
            continue;
        };
        let before = if backward { &shifted[..] } else { path };
        let Some(removed) = stage.get(&before[..depth]) else {
            continue;
        };
        match shift_slot(*slot, removed, backward) {
            Ok(moved) => shifted[depth] = PathStep::Index(moved),
            Err(gone) => return gone,
        }
    }
    Shifted::Path(shifted)
}

/// Put the targets of a pipe's writes in one coordinate system each can be reconciled in (#870,
/// #2512), or decline with `None`.
///
/// A `del` at an array index renumbers every later slot, so a static index written in one stage
/// names one node before a `del` and another after it: `.arr[1] = ... | del(.arr[0])` and
/// `del(.arr[0]) | .arr[0] = ...` touch the same node, and name it differently. The reconcile
/// reads two kinds of index:
///
/// - the slot a `del` removed, in the *pristine* array ([`array_sources`] remaps against it);
/// - every other step, which is descended into by the slot the node holds in the *result*
///   ([`descend_index`]).
///
/// Each target is carried across the stages that disagree with it: a `del`'s own last index back
/// across the `del`s before it, and every other step forward across the `del`s after it. A node
/// a later stage removes needs no target (it is gone from the result), so its targets are
/// dropped.
///
/// One stage's `del`s may nest (`del(.a[0], .a[1].b[0])`, #8481): they all name nodes of the
/// array as it was, so a deeper target is carried across its own stage's removals as across a
/// later stage's, and one the stage removes the whole of is dropped.
///
/// Pipes whose `del`s touch no array another write reaches are returned untouched. Declined
/// (leaving the positional walk), where [`resolve_negative_steps`] leaves a negative index: a
/// renumbering `del` that has one, and any pipe with nesting `del`s that holds one. A write past
/// the end of the array is resolved but still prints the old way: the array it makes is longer
/// than the survivors [`array_sources`] predicts.
fn resolve_stage_order(out: Vec<WriteTarget>) -> Option<Vec<WriteTarget>> {
    // A `del` renumbers a target that goes through the array it removes a slot of. Deletions of the
    // same array in one stage are exempt: `array_sources` removes them as one set, which is what
    // `del(.arr[0], .arr[2])` means.
    // Whether any target is renumbered at all, whether one stage's `del`s nest, and whether the
    // renumbering `del` has a negative index (which slot it removes depends on a length `doc`
    // could not give). Asked once per stage and array, not per pair: a `del` may name thousands of
    // one array's slots (#9193), and no `del` renumbers itself.
    let mut dels: HashMap<&[PathStep], BTreeMap<usize, bool>> = HashMap::new();
    for d in out.iter().filter(|d| renumbers_array(d)) {
        if let Some((slot, array)) = d.path.split_last() {
            *dels.entry(array).or_default().entry(d.stage).or_default() |=
                matches!(slot, PathStep::Index(slot) if *slot < 0);
        }
    }
    let (mut related, mut nested, mut negative) = (false, false, false);
    for t in out.iter().filter(|_| !dels.is_empty()) {
        for through in 0..t.path.len() {
            for (stage, from_end) in dels.get(&t.path[..through]).into_iter().flatten() {
                let of_same_array =
                    *stage == t.stage && t.kind == WriteKind::Del && t.path.len() == through + 1;
                if !of_same_array {
                    related = true;
                    nested |= *stage == t.stage;
                    negative |= *from_end;
                }
            }
        }
    }
    if !related {
        return Some(out);
    }
    // A nesting stage moves nodes that a negative step elsewhere may name without matching it.
    let counts_from_end = |t: &WriteTarget| {
        t.path
            .iter()
            .any(|step| matches!(step, PathStep::Index(slot) if *slot < 0))
    };
    if negative || (nested && out.iter().any(counts_from_end)) {
        return None;
    }

    let out = expand_repeated_dels(out);
    let mut stages: BTreeMap<usize, RemovalsByArray> = BTreeMap::new();
    for d in out.iter().filter(|d| renumbers_array(d)) {
        let Some((PathStep::Index(slot), array)) = d.path.split_last() else {
            continue;
        };
        // Nothing else goes through this array (checked above), so what it removes is moot.
        if *slot < 0 {
            continue;
        }
        let removals = stages.entry(d.stage).or_default();
        removals.entry(array.to_vec()).or_default().push(*slot);
    }
    for removed in stages.values_mut().flat_map(HashMap::values_mut) {
        *removed = effective_removals(removed);
    }

    let mut resolved = Vec::with_capacity(out.len());
    'targets: for target in out {
        let renumbers = renumbers_array(&target);
        // Everything that is descended into reads as the result does: carried forward across this
        // stage and the ones after it. A `del`'s own last index is the exception, and keeps the
        // slot of the array it was removed from.
        let steps = target.path.len() - usize::from(renumbers);
        let mut path = target.path[..steps].to_vec();
        for (_, stage) in stages.range(target.stage..) {
            match shift_through_arrays(&path, stage, false) {
                Shifted::Path(shifted) => path = shifted,
                Shifted::Removed => continue 'targets,
                Shifted::Unknown => return None,
            }
        }
        if renumbers {
            let mut pristine = target.path.clone();
            for (_, stage) in stages.range(..target.stage).rev() {
                match shift_through_arrays(&pristine, stage, true) {
                    Shifted::Path(shifted) => pristine = shifted,
                    Shifted::Removed | Shifted::Unknown => return None,
                }
            }
            path.extend(pristine.pop());
        }
        resolved.push(WriteTarget { path, ..target });
    }
    Some(resolved)
}

/// The array and the non-negative slot a `del` target removes.
fn del_slot(d: &WriteTarget) -> Option<(&[PathStep], usize)> {
    match d.path.split_last() {
        Some((PathStep::Index(slot), array)) if renumbers_array(d) && *slot >= 0 => {
            Some((array, *slot as usize))
        }
        _ => None,
    }
}

/// Replace the `del`s of one stage that name a slot of one array more than once by one `del` per
/// slot they remove (#8551): `del(.a[0], .a[0])` removes the first two elements, so it is
/// `del(.a[0], .a[1])` as far as the walk across stages is concerned. Left as written, each
/// mention would be carried back to the pristine array on its own and name the same slot twice,
/// where the stage's second removal is the slot after the first in the array the stage read.
fn expand_repeated_dels(out: Vec<WriteTarget>) -> Vec<WriteTarget> {
    let mut groups: HashMap<(usize, &[PathStep]), Vec<usize>> = HashMap::new();
    for d in &out {
        if let Some((array, slot)) = del_slot(d) {
            groups.entry((d.stage, array)).or_default().push(slot);
        }
    }
    // The groups that repeat a slot, with the slots they remove. The others pass through.
    let mut expanded: HashMap<(usize, Vec<PathStep>), Vec<usize>> = groups
        .into_iter()
        .filter_map(|((stage, array), slots)| {
            let mut distinct = slots.clone();
            distinct.sort_unstable();
            distinct.dedup();
            (distinct.len() < slots.len())
                .then(|| ((stage, array.to_vec()), effective_removals(&slots)))
        })
        .collect();
    if expanded.is_empty() {
        return out;
    }
    let mut resolved = Vec::with_capacity(out.len());
    for d in out {
        let Some((array, _)) = del_slot(&d) else {
            resolved.push(d);
            continue;
        };
        let Some(removed) = expanded.get_mut(&(d.stage, array.to_vec())) else {
            resolved.push(d);
            continue;
        };
        // The group's first mention stands for every slot it removes; the others are dropped.
        for slot in std::mem::take(removed) {
            let mut one = d.clone();
            if let Some(last) = one.path.last_mut() {
                *last = PathStep::Index(slot as i64);
            }
            resolved.push(one);
        }
    }
    resolved
}

/// Whether a target path matches an entry in `live_int_keys` (#8726), allowing a numeric
/// `OwnedValue::Int(n)` step (from an unresolved post-shift `PathStep::Index(n)` on a mapping)
/// to match the mapping's `OwnedValue::String(n.to_string())` key.
fn path_matches_live_int_key(values: &[OwnedValue], entry: &[OwnedValue]) -> bool {
    if values.len() != entry.len() {
        return false;
    }
    values.iter().zip(entry).all(|(step, key)| {
        step == key
            || matches!(
                (step, key),
                (OwnedValue::Int(n), OwnedValue::String(k)) if n.to_string() == k.as_str()
            )
    })
}

/// Advance `live_int_keys` past one stage's replacements and deletions (#8726).
fn advance_live_int_keys(
    stage_ops: &[(&[PathStep], WriteKind, bool)],
    live_int_keys: &mut Vec<Vec<OwnedValue>>,
) {
    if live_int_keys.is_empty() {
        return;
    }
    let mut removed_keys: Vec<(Vec<OwnedValue>, String)> = Vec::new();
    let mut array_mentions: Vec<(Vec<OwnedValue>, Vec<usize>)> = Vec::new();
    for &(path, kind, replaces_subtree) in stage_ops {
        let Some(values) = path_steps_as_values(path) else {
            continue;
        };
        match kind {
            WriteKind::Set if replaces_subtree => {
                live_int_keys
                    .retain(|entry| entry.len() <= values.len() || !entry.starts_with(&values));
            }
            WriteKind::Set => {}
            WriteKind::Del => {
                let Some((last, parent)) = values.split_last() else {
                    live_int_keys.clear();
                    return;
                };
                match last {
                    OwnedValue::String(key) => {
                        removed_keys.push((parent.to_vec(), key.to_string()));
                    }
                    OwnedValue::Int(slot) if *slot >= 0 => {
                        let slot = *slot as usize;
                        match array_mentions.iter_mut().find(|(a, _)| a[..] == parent[..]) {
                            Some((_, slots)) => slots.push(slot),
                            None => array_mentions.push((parent.to_vec(), vec![slot])),
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if removed_keys.is_empty() && array_mentions.is_empty() {
        return;
    }
    let array_removals: Vec<(Vec<OwnedValue>, Vec<usize>)> = array_mentions
        .into_iter()
        .map(|(array, slots)| (array, effective_removals(&slots)))
        .collect();
    *live_int_keys = std::mem::take(live_int_keys)
        .into_iter()
        .filter_map(|path| {
            let mut out = path.clone();
            for (container, key) in &removed_keys {
                if path.len() > container.len() && path[..container.len()] == container[..] {
                    if let OwnedValue::String(k) = &path[container.len()] {
                        if k.as_str() == key {
                            return None;
                        }
                    }
                }
            }
            for (container, removed) in &array_removals {
                if path.len() > container.len() && path[..container.len()] == container[..] {
                    if let OwnedValue::Int(slot) = &path[container.len()] {
                        let Ok(slot_u) = usize::try_from(*slot) else {
                            continue;
                        };
                        if removed.binary_search(&slot_u).is_ok() {
                            return None;
                        }
                        let shift = removed.partition_point(|&r| r < slot_u);
                        if shift > 0 {
                            out[container.len()] = OwnedValue::Int((slot_u - shift) as i64);
                        }
                    }
                }
            }
            Some(out)
        })
        .collect();
}

/// `targets` with every path that goes *through* an alias position (`.other.p[0]` where `other` is
/// `*b`) moved onto the anchor's node (`.base.p[0]`), as the evaluator writes it (#1351, #8548).
/// A path that ends at the alias stays: it rebinds the position and leaves the anchor alone.
///
/// Walks stages in execution order, rebasing the live alias groups and int-keyed mapping entries
/// past each stage's `del`s and dropping aliases rebound by a `Set` (#8726, #8762), so a write
/// after `del(.s[0])` or `delpaths(...)` still lands on the anchor's moved position before
/// [`resolve_stage_order`] aligns coordinates, and no-op `del`s of int-keyed mapping entries are
/// discarded before reconciliation.
fn redirect_targets_through_aliases(
    targets: Vec<WriteTarget>,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    int_keys: &[Vec<OwnedValue>],
) -> Vec<WriteTarget> {
    if (groups.is_empty() && int_keys.is_empty()) || targets.is_empty() {
        return targets;
    }
    let mut live_groups: Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)> = groups.to_vec();
    let mut live_int_keys: Vec<Vec<OwnedValue>> = int_keys.to_vec();
    let mut invalidated_arrays: Vec<Vec<OwnedValue>> = Vec::new();
    let hops: usize = groups
        .iter()
        .map(|(_, aliases)| aliases.len())
        .sum::<usize>()
        + 1;

    let mut kept = Vec::with_capacity(targets.len());
    let mut iter = targets.into_iter().peekable();
    while let Some(first) = iter.next() {
        let stage = first.stage;
        let mut stage_targets = vec![first];
        while iter.peek().is_some_and(|t| t.stage == stage) {
            stage_targets.push(iter.next().expect("peeked"));
        }

        // 1. Redirect every target in this stage through the currently live alias groups.
        if !live_groups.is_empty() {
            for target in &mut stage_targets {
                target.path = redirect_path_with_live_groups(
                    &target.path,
                    &live_groups,
                    &invalidated_arrays,
                    hops,
                    false,
                );
            }
        }

        // 2. Drop no-op `del` targets that land on a live int-keyed mapping entry (#8726).
        if !live_int_keys.is_empty() {
            stage_targets.retain(|target| {
                if target.kind != WriteKind::Del {
                    return true;
                }
                let Some(values) = path_steps_as_values(&target.path) else {
                    return true;
                };
                !live_int_keys
                    .iter()
                    .any(|entry| path_matches_live_int_key(&values, entry))
            });
        }

        // 3. Advance `live_groups` and `live_int_keys` past surviving ops for later stages.
        let stage_ops: Vec<(&[PathStep], WriteKind, bool)> = stage_targets
            .iter()
            .map(|t| (t.path.as_slice(), t.kind, t.fresh))
            .collect();
        let _ = advance_live_groups(&stage_ops, &mut live_groups, &mut invalidated_arrays);
        let int_key_ops: Vec<(&[PathStep], WriteKind, bool)> = stage_targets
            .iter()
            .map(|t| (t.path.as_slice(), t.kind, t.fresh || t.copies))
            .collect();
        advance_live_int_keys(&int_key_ops, &mut live_int_keys);

        kept.extend(stage_targets);
    }

    kept
}

mod reconcile;
use reconcile::*;

/// What a `--split-exp` run knows about the files it names (#7028): the paths written so far, to warn
/// when one is written twice, and the output format the run was asked for, which decides the extension
/// yq appends to a name that has none. `OutputConfig` cannot say the latter, since an encoder format
/// (`-o=props` and the rest) runs as a YAML-output run over the encoded text.
///
/// It also holds the output encoder of the run, if there is one (#7036): without `--split-exp` the
/// program is wrapped in it, so every result is the encoded text, but a name expression has to read the
/// result itself (`-o=props -s '.a'` names the file after `.a`, not after `a = 1`). A split run leaves
/// the program unwrapped and encodes each result here, after its name is known.
struct SplitFiles {
    written: std::collections::HashSet<String>,
    name_format: OutputFormat,
    encoder: Option<YqOutputEncoder>,
    /// Set when the encoder refused a result, or the name expression raised an error, and yq's
    /// stop-at-the-first-error rule ends the run (#2810, #7036, #7065): the loops stop writing.
    run_ended: bool,
    /// Whether an earlier result of the run has been written (#7053). yq writes every file through
    /// one printer, which keeps its "document already printed" state across them: the first result
    /// of a document after the run's first is written with the `---` separator, as it is on stdout.
    doc_streamed: bool,
    /// The same state where the results' documents and files are known (#9399).
    printed: PrintedOrigins,
}

impl SplitFiles {
    fn new(name_format: OutputFormat, encoder: Option<YqOutputEncoder>) -> Self {
        Self {
            written: std::collections::HashSet::new(),
            name_format,
            encoder,
            run_ended: false,
            doc_streamed: false,
            printed: PrintedOrigins::default(),
        }
    }
}

#[derive(Clone, Copy)]
enum SplitCursor<'a> {
    Yaml(YamlCursor<'a, Vec<u64>>),
    Json(JsonCursor<'a>),
}

#[derive(Default)]
struct SplitNode<'a>(Option<SplitCursor<'a>>, Option<YamlCursor<'a, Vec<u64>>>);

fn split_reads_context(e: &Expr) -> bool {
    reads_node_context(e) || jq::walk::contains_builtin(e, |b| matches!(b, Builtin::Type))
}

#[cold]
#[inline(never)]
fn eval_cursor<C: DocumentCursor + Copy>(c: C, e: &Expr, sink: &mut ErrorSink) -> Vec<OwnedValue> {
    let qr: QueryResult<'_, Vec<u64>> = match eval_with_cursor_using::<YqSemantics, _>(e, c)
        .collect_owned_with_escape::<YqSemantics>()
    {
        Ok((vals, None)) => QueryResult::ManyOwned(vals),
        Ok((vals, Some(ctrl))) => QueryResult::Partial(vals, ctrl),
        Err(err) => QueryResult::Error(err), // patchcov: coverage tolerate-line reason="unreachable: cursor was already validated when parsed"
    };
    query_result_to_owned_values(qr, sink)
}

#[cold]
#[inline(never)]
fn split_name_values(
    val: &OwnedValue,
    tree: &CommentTree,
    expr: &Expr,
    node: &SplitNode<'_>,
    sort: bool,
    sink: &mut ErrorSink,
) -> Result<Vec<OwnedValue>> {
    // #9511: the encoder may have replaced the result's aliases, and the name may write.
    let _alias_operands = jq::enter_alias_refusal_scope(None);
    if let Some(c) = node.0 {
        return Ok(match c {
            SplitCursor::Yaml(c) => eval_cursor(c, expr, sink),
            SplitCursor::Json(c) => eval_cursor(c, expr, sink),
        });
    }
    let mut buf = Vec::new();
    let lc = jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::Line | Builtin::Column));
    if !lc
        && !matches!(tree, CommentTree::Silent(_))
        && !matches!(tree, CommentTree::Leaf(m) if m.is_empty())
        && split_reads_context(expr)
    {
        let _w = WrapScalarsGuard::enable();
        let cfg = OutputConfig::read_back_probe(sort);
        let _ = write_result(&mut buf, val, tree, &cfg, None);
    }
    if let Some(Ok(idx)) = (!buf.is_empty()).then(|| YamlIndex::build_yq(&buf)) {
        if let Some(root) = idx.root(&buf).first_child() {
            return Ok(eval_cursor(root, expr, sink));
        }
    }
    evaluate_input(val, expr, sink)
}

#[cold]
#[inline(never)]
fn split_encode(
    enc: &YqOutputEncoder,
    val: &OwnedValue,
    tree: &CommentTree,
    node: &SplitNode<'_>,
    sort: bool,
    sink: &mut ErrorSink,
) -> Option<OwnedValue> {
    if let Some(SplitCursor::Yaml(c)) = node.0.filter(|_| !sort) {
        let fmt = Expr::Format(FormatType::YqOutput(enc.clone()));
        match eval_with_cursor_using::<YqSemantics, _>(&fmt, c) {
            GenericResult::Owned(text @ OwnedValue::String(_)) => return Some(text),
            GenericResult::Error(e) => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                return None;
            }
            _ => {} // patchcov: coverage tolerate-line reason="unreachable: Expr::Format only returns Owned(String) or Error"
        }
    }
    match jq::format_yq_encoder_from_tree(enc, val, tree, node.1.as_ref()) {
        Ok(text) => Some(OwnedValue::String(text.into())),
        Err(e) => {
            sink.report(DiagStyle::Yq, &e, &no_location());
            None
        }
    }
}

type SplitNodes = (usize, bool, Vec<Option<usize>>);
thread_local! {
    static SPLIT_NODES: core::cell::RefCell<Option<SplitNodes>> =
        const { core::cell::RefCell::new(None) };
}

struct SplitNodesGuard;
impl Drop for SplitNodesGuard {
    fn drop(&mut self) {
        SPLIT_NODES.with(|s| *s.borrow_mut() = None);
    }
}

thread_local! {
    static JSON_OUTPUT_MODE: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

struct JsonOutputModeGuard(bool);
impl JsonOutputModeGuard {
    fn enter(active: bool) -> Self {
        Self(JSON_OUTPUT_MODE.with(|s| s.replace(active)))
    }
}
impl Drop for JsonOutputModeGuard {
    fn drop(&mut self) {
        JSON_OUTPUT_MODE.with(|s| s.set(self.0));
    }
}

/// Where a result stands in a `--split-exp` run (#7053, #9427).
struct SplitPosition<'a> {
    /// Its zero-based output index, which `$index` is bound to.
    output_index: i64,
    /// Its document and file, and whether it was built with none (#9399, #9474): yq's printer
    /// separates the results by them, and `di`, `fi` and `filename` in the name expression read
    /// them.
    origin: Option<jq::ResultOrigin>,
    /// Whether a separator comes before it where `origin` does not say: it is the first result its
    /// document produced.
    first_in_doc: bool,
    node: SplitNode<'a>,
}

/// Evaluate `split_expr` against `result` with `$index` bound to
/// `output_index`, name the file after the first value it produces as yq does
/// (see below), and write `result` (serialized through `output_config`, color
/// forced off, matching `--inplace`) to that path.
///
/// The name is the first value's scalar text (#7029): a string as it is, a number,
/// boolean or `null` as it prints, and nothing for a mapping, a sequence or no value, as
/// yq v4.53.3 does; later values are ignored. An error the expression raises is
/// reported through `sink` — the same "continue, exit 1 at the end" convention used
/// for other uncaught evaluation errors in this file — rather than aborting
/// the run outright.
///
/// The printer's document separator comes before `result` when `at` says its document is another than
/// the one before it (#7053): never before the run's first result, never under `--no-doc`, and only
/// for the encodings that write one. Two results of one document are written back to back as they
/// are on stdout (#2486), and a document that opens with a `---` of its own has no second one.
fn write_split_result(
    result: &OwnedValue,
    comments: &CommentTree,
    split_expr: &Expr,
    at: SplitPosition<'_>,
    output_config: &OutputConfig,
    files: &mut SplitFiles,
    sink: &mut ErrorSink,
) -> Result<()> {
    let SplitPosition {
        output_index,
        origin,
        first_in_doc,
        node,
    } = at;
    let _origin_scope = if EMPTY_DOCUMENT_RUN.with(Cell::get) {
        None
    } else if matches!(node.0, Some(SplitCursor::Json(_))) {
        Some(jq::enter_json_result_origin_scope(origin))
    } else {
        origin.map(jq::enter_result_origin_scope)
    };
    let index_val = OwnedValue::Int(output_index);
    let per_result_expr = jq::substitute_vars_yq(split_expr, [("index", &index_val)]);

    // Snapshotted before evaluating the split-filename expression, so the
    // check below can tell "this call's own expression halted" from "the
    // *main* expression already halted and `result` is an output-bearing
    // `Partial` prefix that still owes its file" (#791): `sink.halted()` is
    // sticky for the whole run (`request_halt`'s "first halt wins"), so
    // without this snapshot every `write_split_result` call after a
    // mid-stream halt would misread the already-set flag as its own and
    // skip writing a result that must still be split out.
    let halted_before = sink.halted().is_some();

    let reports_before = sink.report_count();
    let program_errors_before = sink.program_error_count();
    let sort = output_config.sort_keys;
    let filename_results =
        split_name_values(result, comments, &per_result_expr, &node, sort, sink)?;

    // #7065: an error the name expression raises ends the run as one the program raises does
    // (#2810): yq has written the files before it and writes none after it.
    if sink.ends_run_since(program_errors_before) {
        files.run_ended = true;
        return Ok(());
    }

    // halt/halt_error (#791) inside *this* split expression: not a
    // diagnostic (no `report_count` bump), so an empty result must be
    // checked before the `[]` arms below, or it would be misreported as
    // "produced no output". But a halt that already produced a value (e.g.
    // `"out\($index).yml", halt`) must still fall through to the match below
    // so that value gets written -- only bail early when the halt left
    // nothing behind, or a legitimately-produced filename is silently lost.
    if !halted_before && sink.halted().is_some() && filename_results.is_empty() {
        return Ok(());
    }

    // #7029: yq names the file after the *first* value the expression produced, as that node's scalar
    // text: a number, a boolean or `null` is spelled as it prints (`1.yml`, `null.yml`), and a mapping,
    // a sequence or no value at all is an empty name (`.yml`). Later values are ignored. What yq does
    // not do is refuse any of them, so none is an error here either; an error the expression itself
    // raised was reported by `evaluate_input` (`report_count()` is what tells this call's apart from
    // an earlier result's, #715 follow-up).
    if filename_results.is_empty() && sink.report_count() > reports_before {
        return Ok(());
    }
    let filename = filename_results
        .first()
        .map(jq::yq_node_scalar_text)
        .unwrap_or_default();

    // #7028: yq names the file `<expression result>.<extension>` unless the result already ends in one.
    let filename = split_exp_file_name(&filename, files.name_format);
    if !files.written.insert(filename.clone()) {
        eprintln!("Warning: --split-exp path '{filename}' written more than once; overwriting");
    }

    // #7029: yq's help says "The necessary directories will be created".
    create_split_exp_directories(&filename)?;
    let write_failure = || format!("failed to write --split-exp output file: {filename}");

    // #7036: the result is encoded here, once its name is known. yq opens the file before it encodes,
    // so a result the encoder refuses (`-o=csv` over a mapping) leaves an empty file behind (written
    // below, only for that case) and the error is reported as usual.
    let encoded;
    let (content, content_comments) = match &files.encoder {
        None => (result, comments),
        Some(encoder) => {
            let errors_before_encode = sink.program_error_count();
            let Some(text) = split_encode(encoder, result, comments, &node, sort, sink) else {
                std::fs::write(&filename, b"").with_context(write_failure)?;
                files.run_ended = sink.ends_run_since(errors_before_encode);
                return Ok(());
            };
            encoded = text;
            (&encoded, &CommentTree::empty())
        }
    };

    let mut buf = Vec::new();
    let mut no_color_config = output_config.clone();
    no_color_config.use_color = false;
    // The separator opens a file that is not the run's first. JSON has no separator; every
    // encoder but kyaml is `--no-doc` (see `run_yq`).
    let separates = match origin {
        Some(origin) => files.printed.separates(origin),
        None => first_in_doc,
    };
    if separates && no_color_config.output_format == OutputFormat::Yaml {
        emit_yaml_doc_separator(
            &mut buf,
            &mut files.doc_streamed,
            true,
            no_color_config.no_doc || prints_own_marker(content, content_comments),
        )?;
    }
    files.doc_streamed = true;
    if let Some(origin) = origin {
        files.printed.printed(origin);
    }
    output_value(&mut buf, content, content_comments, &no_color_config, None)?;
    std::fs::write(&filename, &buf).with_context(write_failure)
}

/// The directory yq creates for a `--split-exp` file (#7029): Go's `filepath.Dir`, which is
/// the path with its last element removed and the rest *lexically cleaned* (`.` and empty elements
/// dropped, `x/..` folded away), `.` when nothing is left. So `d/../x.yml` has the directory `.`, nothing
/// is created, and the write fails on the missing `d` as yq's does.
fn split_exp_directory(path: &str) -> std::path::PathBuf {
    use std::path::{Component, Path, PathBuf};
    let mut cleaned: Vec<Component<'_>> = Vec::new();
    let parent = Path::new(path).parent().unwrap_or_else(|| Path::new(""));
    for component in parent.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match cleaned.last() {
                Some(Component::Normal(_)) => {
                    cleaned.pop();
                }
                // `/..` is `/`, and a leading `..` stays.
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => cleaned.push(component),
            },
            other => cleaned.push(other),
        }
    }
    let dir: PathBuf = cleaned.iter().collect();
    if dir.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        dir
    }
}

/// `os.MkdirAll(filepath.Dir(path), 0750)`: every missing directory of the file's path, with mode `0750`
/// (less the umask) on Unix. A component that exists and is not a directory is an error (#7029).
fn create_split_exp_directories(path: &str) -> Result<()> {
    let dir = split_exp_directory(path);
    // The directory of a bare name is the working one: nothing to make, and a run that splits into it
    // would otherwise ask the OS once per result.
    if dir == std::path::Path::new(".") {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o750);
    builder
        .create(&dir)
        .with_context(|| format!("failed to create --split-exp directory: {}", dir.display()))
}

/// The extension yq (v4.53.3) appends to a `--split-exp` file name for `format` (#7028): `json` and
/// `properties` for those two encoders, `yml` for every other, `xml`, `toml`, `csv` and `lua` among
/// them (captured per `-o`, not inferred).
fn split_exp_extension(format: OutputFormat) -> &'static str {
    match format {
        OutputFormat::Json => "json",
        OutputFormat::Props => "properties",
        // Listed, not a wildcard, so a new format has to choose its extension here.
        OutputFormat::Yaml
        | OutputFormat::Auto
        | OutputFormat::Shell
        | OutputFormat::Csv
        | OutputFormat::Tsv
        | OutputFormat::Lua
        | OutputFormat::Xml
        | OutputFormat::Kyaml
        | OutputFormat::Toml
        | OutputFormat::Ini
        | OutputFormat::Base64
        | OutputFormat::Uri => "yml",
    }
}

/// Whether `name` already ends in an extension in the sense yq tests: a `.` followed by one or more
/// ASCII letters or digits at the very end, `\.[a-zA-Z0-9]+$` (#7028). Not `Path::extension`: a name
/// that ends in `.`, in `.a-b` or in a non-ASCII letter has none, and `x.1`, `x.tar.gz` and `x.YML` do.
fn split_exp_name_has_extension(name: &str) -> bool {
    let tail = name
        .bytes()
        .rev()
        .take_while(u8::is_ascii_alphanumeric)
        .count();
    // A name that is all letters and digits (`x1`) has no byte before its tail.
    tail > 0
        && name
            .len()
            .checked_sub(tail + 1)
            .is_some_and(|dot| name.as_bytes()[dot] == b'.')
}

/// The path `--split-exp` writes for the expression's `name`: `name` itself when it already ends in an
/// extension, else `name.<extension of the output format>` (#7028).
fn split_exp_file_name(name: &str, format: OutputFormat) -> String {
    if split_exp_name_has_extension(name) {
        name.to_owned()
    } else {
        format!("{name}.{}", split_exp_extension(format))
    }
}

mod anchor_soundness;
use anchor_soundness::*;

/// Whether `expr` is *static navigation* — a chain of `Expr::Field`/
/// `Expr::Index` steps through `Expr::Paren`/`Expr::Optional`, e.g. `.b`,
/// `.a.b`, `.b?`, `(.b)` — and if so, the [`TreeStep`] path it names.
///
/// `.["b"]` needs no case of its own: the parser already folds a
/// constant-string index to [`Expr::Field`] (see that variant's own doc
/// comment), so it reaches the `Expr::Field` arm below like `.b` would.
/// A negative [`Expr::Index`] is deliberately excluded (`None`) — resolving
/// `.[-1]` needs the target array's length, which a purely syntactic path
/// can't supply, and this function only ever runs against a path/value pair
/// that must be statically knowable from the AST alone.
///
/// No `Expr::Identity` arm: the root node can never itself carry an
/// `Aliases` mark that survives to the emitter (a root `*name` result is
/// always resolved to its value — see `output_value`'s own note on why),
/// so treating bare `.` as an empty static path would only complicate this
/// function's callers for a case whose answer is always "no mark" anyway.
///
/// Used by [`propagate_assign_alias_marks`] (#2497) to recognise both an
/// assignment's `path` and its `value` operand as "just navigation", the
/// narrow class where copying a mark from one path to another is safe: an
/// arithmetic or other computed `value` (`.c = (.b + 1)`) returns `None`
/// here, so the pass leaves that assignment's target un-aliased — refusing
/// real yq's own data-loss bug on that shape rather than reproducing it
/// (rule 4(b), see the entry this issue adds to
/// `docs/compliance/yq/limitations.md`).
fn static_nav_steps(expr: &Expr) -> Option<Vec<TreeStep<'_>>> {
    static_nav_steps_in(expr, None)
}

/// [`static_nav_steps`], with a spelled integer key (`.m[0x1]`, `.s[01]`, #7999) resolved against
/// `doc`, the document the navigation reads: the key of its text where it indexes a mapping, the
/// slot of its value anywhere else. With no document it is the slot, the integer index the parser
/// folded such a key to before #7999, so a navigation through one is static as it always was.
fn static_nav_steps_in<'e>(expr: &'e Expr, doc: Option<&OwnedValue>) -> Option<Vec<TreeStep<'e>>> {
    let mut steps = Vec::new();
    push_static_nav_steps(expr, doc, &mut steps).then_some(steps)
}

/// The body of [`static_nav_steps_in`]: `expr`'s steps pushed onto `out`, which holds the steps
/// before it (what a spelled key is resolved under); `false` for anything else.
fn push_static_nav_steps<'e>(
    expr: &'e Expr,
    doc: Option<&OwnedValue>,
    out: &mut Vec<TreeStep<'e>>,
) -> bool {
    match expr {
        Expr::Field(name) => {
            out.push(TreeStep::Key(name.as_str()));
            true
        }
        Expr::Index { idx, .. } if *idx >= 0 => {
            out.push(TreeStep::Index(*idx as usize));
            true
        }
        // #2126: a `del()` argument keeps `.["b"]` as a bracket on its target; the same
        // navigation as `.b`.
        Expr::IndexExpr { target, .. } => {
            // `.["b"]` is a bracket on the root node (`Identity`), which has no steps of its
            // own: the bare-root case this function otherwise declines.
            if !matches!(**target, Expr::Identity) && !push_static_nav_steps(target, doc, out) {
                return false;
            }
            if let Some((_, name)) = expr.literal_bracket_key() {
                // patchcov: coverage tolerate reason="unreachable from the CLI: the parser keeps `.["b"]` as a bracket on a navigable target only inside a `del()` argument (#2126), and no caller of `static_nav_steps` is handed one (a `(A + B)["k"]` target is refused above); kept so the two spellings of a field stay one step"
                out.push(TreeStep::Key(name));
                return true;
                // patchcov: coverage end
            }
            let Some((_, idx, text)) = expr.spelled_int_bracket() else {
                return false;
            };
            let on_mapping = doc
                .and_then(|doc| owned_value_at(doc, &meta_path_of(out)))
                .is_some_and(|node| matches!(node, OwnedValue::Object(_)));
            match (on_mapping, usize::try_from(idx)) {
                (true, _) => out.push(TreeStep::Key(text)),
                (false, Ok(idx)) => out.push(TreeStep::Index(idx)),
                // A negative slot is declined, as `.[-1]` is.
                (false, Err(_)) => return false,
            }
            true
        }
        Expr::Paren(inner) | Expr::Optional(inner) => push_static_nav_steps(inner, doc, out),
        Expr::Pipe(stages) => stages
            .iter()
            .all(|stage| push_static_nav_steps(stage, doc, out)),
        _ => false,
    }
}

/// Extract `expr`'s `(path, value)` pairs when its shape is a plain
/// [`Expr::Assign`] (`=`), or a [`Expr::Pipe`] containing one or more such
/// assigns applied in order (`.c = .b | .d = .c`), unwrapping
/// `Expr::Paren`/`Expr::Optional` around the whole expression or any one
/// stage.
///
/// A `Pipe` stage that is not itself a plain `=` (`Identity`, `select`,
/// `del`, `debug`, `|=`, a compound assign, ...) is skipped rather than
/// aborting the whole scan — [`propagate_assign_alias_marks`] is only ever
/// called once [`is_alias_sensitive_assign`] has already vetted `expr`'s
/// *overall* shape as path-preserving, so a pass-through stage sitting
/// between two `=` stages (`del(.z) | .c = .b`, `.c = .b | select(true)`,
/// `. | .c = .b`) is already known not to disturb any path this scan
/// cares about; only the stages this function doesn't know how to reason
/// about (a filter applied to the existing value, rather than a value
/// expression to copy) are left out. `.a |= .b`, `.a += .b`, etc. always
/// fall into that skipped category and are left for
/// `enforce_anchor_soundness` alone to settle (#2497's own scope note
/// excludes `|=`).
///
/// Returns `None` only when the *top-level* shape isn't one of
/// `Assign`/`Paren`/`Optional`/`Pipe` at all — a lone `select(...)` or
/// `del(...)` with no `=` anywhere reaches here only via a `Pipe`, since a
/// bare non-assign expression never satisfies `is_alias_sensitive_assign`'s
/// own `contains_assign` check on its own.
fn collect_assign_chain(expr: &Expr) -> Option<Vec<(&Expr, &Expr)>> {
    match expr {
        Expr::Assign { path, value } => Some(vec![(path.as_ref(), value.as_ref())]),
        Expr::Paren(inner) | Expr::Optional(inner) => collect_assign_chain(inner),
        Expr::Pipe(stages) => {
            let mut pairs = Vec::new();
            for stage in stages {
                if let Some(stage_pairs) = collect_assign_chain(stage) {
                    pairs.extend(stage_pairs);
                }
            }
            Some(pairs)
        }
        _ => None,
    }
}

/// One stage of a pipe inspected by [`propagate_assign_alias_marks`] (#8834).
enum AliasMarkStage<'e> {
    Assign(&'e Expr, &'e Expr),
    /// `+=` or `-=` (the two compound assignments that can place an existing node into a target,
    /// #5249).
    CompoundAssign(&'e AssignOp, &'e Expr, &'e Expr),
    Del(Vec<Vec<PathStep>>),
    /// A `del` / `delpaths` whose paths are not static (may renumber unknown arrays).
    UnknownDel,
    /// Any other non-passthrough stage (`|=`, `*=`, `//=`, `setpath`, ...).
    Other,
}

/// Extract the full sequence of `Assign`, `CompoundAssign` (`+=`/`-=`), `Del`/`DelPaths`, and
/// opaque stages in `expr` (#8834, #5249), mirroring [`collect_assign_chain`]'s top-level shape
/// rules while keeping `del`/`delpaths` stages in place so assignment coordinates can be rebased
/// past array deletions.
fn collect_alias_mark_stages(expr: &Expr) -> Option<Vec<AliasMarkStage<'_>>> {
    match expr {
        Expr::Assign { path, value } => {
            Some(vec![AliasMarkStage::Assign(path.as_ref(), value.as_ref())])
        }
        Expr::CompoundAssign {
            op: op @ (AssignOp::Add | AssignOp::Sub),
            path,
            value,
        } => Some(vec![AliasMarkStage::CompoundAssign(
            op,
            path.as_ref(),
            value.as_ref(),
        )]),
        Expr::Builtin(Builtin::Del(inner)) => {
            let has_slice = jq::walk::any_subexpr(inner, &mut |e| {
                matches!(e, Expr::Slice { .. } | Expr::SliceExpr { .. })
            });
            Some(vec![if has_slice {
                AliasMarkStage::UnknownDel
            } else {
                match static_del_paths(inner) {
                    Some(paths) => AliasMarkStage::Del(paths),
                    None => AliasMarkStage::UnknownDel,
                }
            }])
        }
        Expr::Update { path, filter } if is_self_deleting_update_filter(filter) => {
            if !is_non_root_update_del_path(path) {
                return Some(Vec::new());
            }
            let has_slice = jq::walk::any_subexpr(path, &mut |e| {
                matches!(e, Expr::Slice { .. } | Expr::SliceExpr { .. })
            });
            Some(vec![if has_slice {
                AliasMarkStage::UnknownDel
            } else {
                match static_del_paths(path) {
                    Some(paths) => AliasMarkStage::Del(paths),
                    None => AliasMarkStage::UnknownDel,
                }
            }])
        }
        Expr::Builtin(Builtin::DelPaths(paths)) => {
            let Expr::Array(inner) = paths.as_ref() else {
                return Some(vec![AliasMarkStage::UnknownDel]);
            };
            let mut out = Vec::new();
            for item in array_literal_items(inner) {
                let mut steps = Vec::new();
                if !literal_path_steps(item, &mut steps) || steps.is_empty() {
                    return Some(vec![AliasMarkStage::UnknownDel]);
                }
                out.push(AliasMarkStage::Del(vec![steps]));
            }
            Some(out)
        }
        Expr::Identity
        | Expr::Builtin(
            Builtin::Select(_) | Builtin::Empty | Builtin::Debug | Builtin::DebugMsg(_),
        ) => Some(Vec::new()),
        Expr::Paren(inner) | Expr::Optional(inner) => collect_alias_mark_stages(inner),
        Expr::Pipe(stages) => {
            let mut out = Vec::new();
            for stage in stages {
                match collect_alias_mark_stages(stage) {
                    Some(stage_items) => out.extend(stage_items),
                    None => out.push(AliasMarkStage::Other),
                }
            }
            Some(out)
        }
        _ => None,
    }
}

/// What one `del` / `delpaths` stage did to array coordinates in [`propagate_assign_alias_marks`].
enum DelStageEffect {
    Known(Vec<StageRemovals>),
    /// An unresolvable `del` on one array (`Some(array)`) or any array (`None`).
    Unknown(Option<Vec<PathStep>>),
}

fn shift_through_del_effect(path: &[PathStep], effect: &DelStageEffect, backward: bool) -> Shifted {
    match effect {
        DelStageEffect::Known(removals) => shift_through_stage(path, removals, backward),
        DelStageEffect::Unknown(Some(array)) => {
            if path.len() > array.len()
                && path[..array.len()] == **array
                && matches!(path[array.len()], PathStep::Index(_))
            {
                Shifted::Unknown
            } else {
                Shifted::Path(path.to_vec())
            }
        }
        DelStageEffect::Unknown(None) => {
            if path.iter().any(|step| matches!(step, PathStep::Index(_))) {
                Shifted::Unknown
            } else {
                Shifted::Path(path.to_vec())
            }
        }
    }
}

enum NavResolve {
    Ok,
    UnresolvedNeg,
    NotStatic,
}

fn push_nav_steps_at_stage(
    expr: &Expr,
    tracker: &StageArrayTracker<'_>,
    out: &mut Vec<PathStep>,
) -> NavResolve {
    match expr {
        Expr::Field(name) => {
            out.push(PathStep::Key(name.clone()));
            NavResolve::Ok
        }
        Expr::Index { idx, .. } => {
            if *idx >= 0 {
                out.push(PathStep::Index(*idx));
                NavResolve::Ok
            } else {
                let Some(slot) = tracker
                    .current_node_and_len(out)
                    .and_then(|(_, _, len)| len)
                    .and_then(|len| resolve_index(*idx, len))
                else {
                    return NavResolve::UnresolvedNeg;
                };
                out.push(PathStep::Index(slot as i64));
                NavResolve::Ok
            }
        }
        Expr::IndexExpr { target, .. } => {
            if !matches!(**target, Expr::Identity) {
                match push_nav_steps_at_stage(target, tracker, out) {
                    NavResolve::Ok => {}
                    other => return other,
                }
            }
            if let Some((_, name)) = expr.literal_bracket_key() {
                out.push(PathStep::Key(name.to_string()));
                return NavResolve::Ok;
            }
            let Some((_, idx, text)) = expr.spelled_int_bracket() else {
                return NavResolve::NotStatic;
            };
            let on_mapping = tracker
                .current_node_and_len(out)
                .is_some_and(|(_, node, _)| matches!(node, OwnedValue::Object(_)));
            if on_mapping {
                out.push(PathStep::Key(text.to_string()));
                NavResolve::Ok
            } else if idx >= 0 {
                out.push(PathStep::Index(idx));
                NavResolve::Ok
            } else {
                let Some(slot) = tracker
                    .current_node_and_len(out)
                    .and_then(|(_, _, len)| len)
                    .and_then(|len| resolve_index(idx, len))
                else {
                    return NavResolve::UnresolvedNeg;
                };
                out.push(PathStep::Index(slot as i64));
                NavResolve::Ok
            }
        }
        Expr::Paren(inner) | Expr::Optional(inner) => push_nav_steps_at_stage(inner, tracker, out),
        Expr::Pipe(stages) => {
            for stage in stages {
                match push_nav_steps_at_stage(stage, tracker, out) {
                    NavResolve::Ok => {}
                    other => return other,
                }
            }
            NavResolve::Ok
        }
        _ => NavResolve::NotStatic,
    }
}

fn resolve_lhs_targets_at_stage(
    expr: &Expr,
    tracker: &StageArrayTracker<'_>,
) -> Option<Vec<Option<Vec<PathStep>>>> {
    match expr {
        Expr::Comma(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.extend(resolve_lhs_targets_at_stage(item, tracker)?);
            }
            Some(out)
        }
        Expr::Paren(inner) => resolve_lhs_targets_at_stage(inner, tracker),
        _ => {
            let mut steps = Vec::new();
            match push_nav_steps_at_stage(expr, tracker, &mut steps) {
                NavResolve::Ok if !steps.is_empty() => Some(vec![Some(steps)]),
                NavResolve::UnresolvedNeg => Some(vec![None]),
                NavResolve::Ok | NavResolve::NotStatic => None,
            }
        }
    }
}

fn path_steps_to_tree_steps(steps: &[PathStep]) -> Option<Vec<TreeStep<'_>>> {
    steps
        .iter()
        .map(|step| match step {
            PathStep::Key(k) => Some(TreeStep::Key(k.as_str())),
            PathStep::Index(i) => usize::try_from(*i).ok().map(TreeStep::Index),
            PathStep::Each | PathStep::Spelled(..) => None,
        })
        .collect()
}

fn path_steps_to_expr(steps: &[PathStep]) -> Option<Expr> {
    if steps.is_empty() {
        return None;
    }
    let mut exprs = Vec::with_capacity(steps.len());
    for step in steps {
        match step {
            PathStep::Key(k) => exprs.push(Expr::Field(k.clone())),
            PathStep::Index(i) => exprs.push(Expr::index(*i)),
            PathStep::Each | PathStep::Spelled(..) => return None,
        }
    }
    Some(Expr::pipe(exprs))
}

fn tree_steps_to_path_steps(steps: &[TreeStep<'_>]) -> Vec<PathStep> {
    steps
        .iter()
        .map(|step| match step {
            TreeStep::Key(k) => PathStep::Key((*k).to_string()),
            TreeStep::Index(i) => PathStep::Index(*i as i64),
        })
        .collect()
}

fn is_rhs_tree_read(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => is_rhs_tree_read(inner),
        Expr::Comma(items) => items.iter().any(is_rhs_tree_read),
        Expr::Array(inner) => is_rhs_tree_read(inner),
        Expr::Object(entries) => entries.iter().any(|e| is_rhs_tree_read(&e.value)),
        Expr::Literal(_) => false,
        _ => is_static_read(expr),
    }
}

fn rewrite_rhs_nav_expr(expr: &Expr, f: &dyn Fn(&Expr) -> Option<Expr>) -> Expr {
    match expr {
        Expr::Paren(inner) => Expr::paren(rewrite_rhs_nav_expr(inner, f)),
        Expr::Comma(items) => Expr::Comma(
            items
                .iter()
                .map(|item| rewrite_rhs_nav_expr(item, f))
                .collect(),
        ),
        Expr::Array(inner) => Expr::Array(Box::new(rewrite_rhs_nav_expr(inner, f))),
        Expr::Object(entries) => Expr::Object(
            entries
                .iter()
                .map(|entry| jq::ObjectEntry {
                    key: entry.key.clone(),
                    value: rewrite_rhs_nav_expr(&entry.value, f),
                })
                .collect(),
        ),
        _ => f(expr).unwrap_or_else(|| expr.clone()),
    }
}

/// Apply precomputed alias marks (`source` / construction `slots`, or clearing when both are
/// `None`) to `targets` in `tree`. When `clear_descendants` is true (used for the stage-order
/// working tree), replacing a container with a non-alias value clears any nested `*alias` marks so
/// later reads of that container do not observe stale aliases.
fn apply_resolved_alias_marks(
    targets: &[Vec<TreeStep<'_>>],
    targets_len: usize,
    source: Option<&CommentTree>,
    slots: Option<&[(Vec<PathStep>, CommentTree)]>,
    clear_descendants: bool,
    tree: &mut CommentTree,
) {
    if let Some(slots) = slots {
        for path_steps in targets {
            if let Some(node) = comment_tree_at_path_mut(tree, path_steps) {
                clear_alias_marks(node);
            }
            for (rel_owned, src) in slots {
                let Some(rel) = path_steps_to_tree_steps(rel_owned) else {
                    continue;
                };
                let full: Vec<TreeStep<'_>> =
                    path_steps.iter().chain(rel.iter()).copied().collect();
                if let Some(node) = comment_tree_at_path_or_create_mut(tree, &full) {
                    clear_alias_marks(node);
                    if src.alias_name().is_some() {
                        node.meta_mut().copy_alias_from(src.meta());
                    }
                    copy_alias_marks(src, node);
                }
            }
        }
        return;
    }
    for path_steps in targets {
        match source {
            // The source node is an alias itself: the target becomes one too, created if
            // the write made it under a parent the tree has no node for (`.c.d = .b`, #2505).
            Some(src) if src.alias_name().is_some() => {
                if let Some(node) = comment_tree_at_path_or_create_mut(tree, path_steps) {
                    node.meta_mut().copy_alias_from(src.meta());
                }
            }
            // A container holding aliases is copied whole by go-yaml's `Set`, so each
            // alias inside it stays one in the copy (`.c = .b` on `b: [*x]`, #2505).
            Some(src) => {
                if let Some(node) = comment_tree_at_path_or_create_mut(tree, path_steps) {
                    clear_alias_marks(node);
                    copy_alias_marks(src, node);
                }
            }
            // A stale mark on the target goes when the write replaced its value. Only for
            // a lone target: a source that is absent writes nothing in yq, so a comma's
            // branches would lose a mark yq keeps (`(.c, .d) = .z` on `c: *x`), the flaw
            // the lone target already has and this pass does not widen.
            None if targets_len == 1 => {
                if let Some(node) = comment_tree_at_path_mut(tree, path_steps) {
                    if clear_descendants {
                        clear_alias_marks(node);
                    } else if matches!(node.anchor_mark(), Some(AnchorMark::Aliases(_))) {
                        node.meta_mut().clear_alias_mark();
                    }
                }
            }
            None => {}
        }
    }
}

/// Apply one assignment stage's alias-mark propagation or clearing to `targets` in `tree`.
/// When `reading` is `Some(pristine)`, the RHS is read from `pristine` instead of `tree`.
fn apply_alias_marks_to_targets(
    targets: &[Vec<TreeStep<'_>>],
    targets_len: usize,
    reading: Option<&CommentTree>,
    value_expr: &Expr,
    tree: &mut CommentTree,
) {
    let src_tree: &CommentTree = reading.unwrap_or(tree);
    let source = last_read_node(src_tree, value_expr)
        .filter(|node| contains_alias_mark(node))
        .cloned();
    // A construction of static reads (`.c = [.b]`, `.c = {"z": .b}`) is a node of its own whose
    // children are copies of the nodes it reads, so each alias among them stays one at its
    // slot (#5249). The slots are read before any target is written, like the source above.
    let slots: Option<Vec<(Vec<PathStep>, CommentTree)>> =
        construction_alias_slots(src_tree, value_expr).map(|found| {
            found
                .into_iter()
                .map(|(steps, node)| (tree_steps_to_path_steps(&steps), node.clone()))
                .collect()
        });
    apply_resolved_alias_marks(
        targets,
        targets_len,
        source.as_ref(),
        slots.as_deref(),
        false,
        tree,
    );
}

/// Apply one stage's already-redirected deletions to the working `CommentTree` in stage order:
/// mapping-key deletions run deepest-first before array deletions (so `del(.s[0], .s[1].k)` deletes
/// `.k` from pre-shift `s[1]`), and array removals run deepest-container-first, descending slot
/// order within each array.
fn apply_dels_to_work_tree(
    work: &mut CommentTree,
    stage_removals: &[StageRemovals],
    redirected_dels: &[Vec<PathStep>],
) {
    let mut key_dels: Vec<&[PathStep]> = Vec::new();
    for path in redirected_dels {
        if path.iter().any(|step| matches!(step, PathStep::Each)) {
            continue;
        }
        if path.is_empty() {
            *work = CommentTree::empty();
            return;
        }
        if matches!(path.last(), Some(PathStep::Key(_))) {
            key_dels.push(path.as_slice());
        }
    }
    key_dels.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for path in key_dels {
        let Some((PathStep::Key(key), parent)) = path.split_last() else {
            continue;
        };
        let Some(parent_steps) = path_steps_to_tree_steps(parent) else {
            continue;
        };
        if let Some(CommentTree::Object(_, fields, _)) =
            comment_tree_at_path_mut(work, &parent_steps)
        {
            fields.shift_remove(key.as_str());
        }
    }
    for (array, removed) in stage_removals.iter().rev() {
        let Some(steps) = path_steps_to_tree_steps(array) else {
            continue;
        };
        if let Some(CommentTree::Array(_, items)) = comment_tree_at_path_mut(work, &steps) {
            for &slot in removed.iter().rev() {
                if let Ok(idx) = usize::try_from(slot) {
                    if idx < items.len() {
                        items.remove(idx);
                    }
                }
            }
        }
    }
}

/// [`propagate_assign_alias_marks`] for a pipe that mixes plain assignments with `del` /
/// `delpaths` (#8834): simulates alias marks in true stage execution order on a working clone of
/// `pristine_tree` (so RHS reads see every earlier assignment and survive later `del`s, and both
/// LHS and RHS paths redirect strictly through live aliases onto their anchors), then applies each
/// assignment's precomputed marks to `tree` at LHS coordinates shifted forward past all later `del`
/// stages (dropping targets removed by a later `del`).
fn propagate_assign_alias_marks_with_dels(
    stages: Vec<AliasMarkStage<'_>>,
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    alias_groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    tree: &mut CommentTree,
) {
    struct ResolvedAssign {
        stage: usize,
        targets_len: usize,
        lhs_targets: Vec<Option<Vec<PathStep>>>,
        source: Option<CommentTree>,
        slots: Option<Vec<(Vec<PathStep>, CommentTree)>>,
        clear_descendants: bool,
    }

    let has_compound = stages
        .iter()
        .any(|s| matches!(s, AliasMarkStage::CompoundAssign(..)));
    let mut cur_value: Option<OwnedValue> = has_compound.then(|| pristine_value.clone());
    let mut tracker = StageArrayTracker::new(pristine_value, alias_groups);
    let mut work = pristine_tree.clone();
    let mut work_desynced = false;
    let mut del_stages: BTreeMap<usize, DelStageEffect> = BTreeMap::new();
    let mut assigns: Vec<ResolvedAssign> = Vec::new();

    let redirect_lhs = |path_expr: &Expr, tracker: &StageArrayTracker<'_>| {
        resolve_lhs_targets_at_stage(path_expr, tracker).map(|list| {
            list.into_iter()
                .map(|opt| {
                    opt.map(|p| {
                        redirect_path_with_live_groups(
                            &p,
                            &tracker.live_groups,
                            &tracker.invalidated_alias_arrays,
                            tracker.hops,
                            false,
                        )
                    })
                })
                .collect::<Vec<Option<Vec<PathStep>>>>()
        })
    };
    let redirect_rhs = |value_expr: &Expr, tracker: &StageArrayTracker<'_>| {
        rewrite_rhs_nav_expr(value_expr, &|leaf| {
            let mut steps = Vec::new();
            match push_nav_steps_at_stage(leaf, tracker, &mut steps) {
                NavResolve::Ok if !steps.is_empty() => {
                    let redirected = redirect_path_with_live_groups(
                        &steps,
                        &tracker.live_groups,
                        &tracker.invalidated_alias_arrays,
                        tracker.hops,
                        false,
                    );
                    path_steps_to_expr(&redirected)
                }
                NavResolve::UnresolvedNeg => Some(Expr::Builtin(Builtin::Empty)),
                NavResolve::Ok | NavResolve::NotStatic => None,
            }
        })
    };

    for (stage_idx, stage) in stages.into_iter().enumerate() {
        match stage {
            AliasMarkStage::Assign(path_expr, value_expr) => {
                let lhs_targets = redirect_lhs(path_expr, &tracker);
                let resolved_rhs = redirect_rhs(value_expr, &tracker);
                let rhs_marks = if !work_desynced {
                    let source = last_read_node(&work, &resolved_rhs)
                        .filter(|node| contains_alias_mark(node))
                        .cloned();
                    let slots: Option<Vec<(Vec<PathStep>, CommentTree)>> =
                        construction_alias_slots(&work, &resolved_rhs).map(|found| {
                            found
                                .into_iter()
                                .map(|(steps, node)| {
                                    (tree_steps_to_path_steps(&steps), node.clone())
                                })
                                .collect()
                        });
                    Some((source, slots))
                } else if !is_rhs_tree_read(value_expr) {
                    Some((None, None))
                } else {
                    None
                };
                if let Some(lhs_targets) = lhs_targets {
                    let has_unresolved = lhs_targets.iter().any(Option::is_none);
                    let targets_len = lhs_targets.len();
                    let replaces_subtree = is_closed_literal(value_expr) || builds_bool(value_expr);
                    let stage_ops: Vec<(Vec<PathStep>, WriteKind, bool)> = lhs_targets
                        .iter()
                        .flatten()
                        .map(|p| (p.clone(), WriteKind::Set, replaces_subtree))
                        .collect();
                    if has_unresolved {
                        cur_value = None;
                    } else {
                        let concrete: Vec<Vec<PathStep>> =
                            lhs_targets.iter().flatten().cloned().collect();
                        if cur_value
                            .as_mut()
                            .is_some_and(|v| !advance_owned_assign(v, &concrete, &resolved_rhs))
                        {
                            cur_value = None;
                        }
                    }
                    if let Some((source, slots)) = rhs_marks {
                        if !work_desynced {
                            let work_targets: Vec<Vec<TreeStep<'_>>> = lhs_targets
                                .iter()
                                .flatten()
                                .filter_map(|p| path_steps_to_tree_steps(p))
                                .collect();
                            if !work_targets.is_empty() {
                                apply_resolved_alias_marks(
                                    &work_targets,
                                    targets_len,
                                    source.as_ref(),
                                    slots.as_deref(),
                                    true,
                                    &mut work,
                                );
                            }
                        }
                        assigns.push(ResolvedAssign {
                            stage: stage_idx,
                            targets_len,
                            lhs_targets,
                            source,
                            slots,
                            clear_descendants: false,
                        });
                    }
                    if has_unresolved {
                        work_desynced = true;
                    }
                    if !stage_ops.is_empty() {
                        tracker.apply_stage(&stage_ops);
                    }
                } else {
                    tracker.invalidate_all();
                    work_desynced = true;
                    cur_value = None;
                }
            }
            AliasMarkStage::CompoundAssign(op, path_expr, value_expr) => {
                let lhs_targets = redirect_lhs(path_expr, &tracker);
                let resolved_rhs = redirect_rhs(value_expr, &tracker);
                if let Some(lhs_targets) = lhs_targets {
                    let has_unresolved = lhs_targets.iter().any(Option::is_none);
                    let stage_ops: Vec<(Vec<PathStep>, WriteKind, bool)> = lhs_targets
                        .iter()
                        .flatten()
                        .map(|p| (p.clone(), WriteKind::Set, false))
                        .collect();
                    if has_unresolved {
                        cur_value = None;
                        work_desynced = true;
                    } else if let Some(mut v) = cur_value.take() {
                        let concrete: Vec<Vec<PathStep>> =
                            lhs_targets.iter().flatten().cloned().collect();
                        if !work_desynced {
                            let writes = resolve_compound_alias_writes(
                                op,
                                &concrete,
                                &resolved_rhs,
                                &v,
                                &work,
                            );
                            apply_compound_alias_writes(&writes, true, &mut work);
                            for write in writes {
                                assigns.push(ResolvedAssign {
                                    stage: stage_idx,
                                    targets_len: usize::from(write.clear_if_none),
                                    lhs_targets: vec![Some(write.target)],
                                    source: write.source,
                                    slots: write.slots,
                                    clear_descendants: write.clear_if_none,
                                });
                            }
                        }
                        if advance_owned_compound(&mut v, op, &concrete, &resolved_rhs) {
                            cur_value = Some(v);
                        }
                    } else {
                        work_desynced = true;
                    }
                    if !stage_ops.is_empty() {
                        tracker.apply_stage(&stage_ops);
                    }
                } else {
                    tracker.invalidate_all();
                    work_desynced = true;
                    cur_value = None;
                }
            }
            AliasMarkStage::Del(raw_paths) => {
                let mut resolved_dels: Vec<Vec<PathStep>> = Vec::new();
                let mut unresolved_dels: Vec<Vec<PathStep>> = Vec::new();
                let mut unknown_array: Option<Option<Vec<PathStep>>> = None;
                for raw in raw_paths {
                    let mut steps = Vec::with_capacity(raw.len());
                    let mut unresolved = false;
                    for step in raw {
                        match step {
                            PathStep::Key(text) => {
                                let on_array = tracker
                                    .current_node_and_len(&steps)
                                    .and_then(|(_, _, len)| len);
                                if let (Some(len), Ok(idx)) = (on_array, text.parse::<i64>()) {
                                    if idx >= 0 {
                                        steps.push(PathStep::Index(idx));
                                    } else if let Some(slot) = resolve_index(idx, len) {
                                        steps.push(PathStep::Index(slot as i64));
                                    } else {
                                        unknown_array = match unknown_array {
                                            None => Some(Some(steps.clone())),
                                            Some(Some(prev)) if prev == steps => Some(Some(prev)),
                                            _ => Some(None),
                                        };
                                        steps.push(PathStep::Index(idx));
                                        unresolved = true;
                                        break;
                                    }
                                } else {
                                    steps.push(PathStep::Key(text));
                                }
                            }
                            PathStep::Spelled(idx, text) => {
                                let on_mapping = tracker.current_node_and_len(&steps).is_some_and(
                                    |(_, node, _)| matches!(node, OwnedValue::Object(_)),
                                );
                                if on_mapping {
                                    steps.push(PathStep::Key(text));
                                } else if idx >= 0 {
                                    steps.push(PathStep::Index(idx));
                                } else if let Some(slot) = tracker
                                    .current_node_and_len(&steps)
                                    .and_then(|(_, _, len)| len)
                                    .and_then(|len| resolve_index(idx, len))
                                {
                                    steps.push(PathStep::Index(slot as i64));
                                } else {
                                    unknown_array = match unknown_array {
                                        None => Some(Some(steps.clone())),
                                        Some(Some(prev)) if prev == steps => Some(Some(prev)),
                                        _ => Some(None),
                                    };
                                    steps.push(PathStep::Index(idx));
                                    unresolved = true;
                                    break;
                                }
                            }
                            PathStep::Index(idx) if idx >= 0 => {
                                steps.push(PathStep::Index(idx));
                            }
                            PathStep::Index(idx) => {
                                if let Some(slot) = tracker
                                    .current_node_and_len(&steps)
                                    .and_then(|(_, _, len)| len)
                                    .and_then(|len| resolve_index(idx, len))
                                {
                                    steps.push(PathStep::Index(slot as i64));
                                } else {
                                    unknown_array = match unknown_array {
                                        None => Some(Some(steps.clone())),
                                        Some(Some(prev)) if prev == steps => Some(Some(prev)),
                                        _ => Some(None),
                                    };
                                    steps.push(PathStep::Index(idx));
                                    unresolved = true;
                                    break;
                                }
                            }
                            PathStep::Each => steps.push(PathStep::Each),
                        }
                    }
                    if unresolved {
                        unresolved_dels.push(steps);
                    } else {
                        resolved_dels.push(steps);
                    }
                }
                if let Some(array) = unknown_array {
                    let mut canon_array = array.map(|arr| {
                        redirect_path_with_live_groups(
                            &arr,
                            &tracker.live_groups,
                            &tracker.invalidated_alias_arrays,
                            tracker.hops,
                            true,
                        )
                    });
                    if let Some(ref arr) = canon_array {
                        let touches_other = resolved_dels.iter().any(|p| {
                            let redirected = redirect_path_with_live_groups(
                                p,
                                &tracker.live_groups,
                                &tracker.invalidated_alias_arrays,
                                tracker.hops,
                                false,
                            );
                            matches!(
                                redirected.split_last(),
                                Some((PathStep::Index(_), parent)) if parent != arr.as_slice()
                            )
                        });
                        if touches_other {
                            canon_array = None;
                        }
                    }
                    let stage_ops: Vec<(Vec<PathStep>, WriteKind, bool)> = resolved_dels
                        .into_iter()
                        .chain(unresolved_dels)
                        .map(|p| (p, WriteKind::Del, false))
                        .collect();
                    if stage_ops.is_empty() {
                        tracker.invalidate_all();
                    } else {
                        tracker.apply_stage(&stage_ops);
                        if canon_array.is_none() {
                            tracker.invalidate_all();
                        }
                    }
                    work_desynced = true;
                    cur_value = None;
                    del_stages.insert(stage_idx, DelStageEffect::Unknown(canon_array));
                } else {
                    let redirected_dels: Vec<Vec<PathStep>> = resolved_dels
                        .iter()
                        .map(|p| {
                            redirect_path_with_live_groups(
                                p,
                                &tracker.live_groups,
                                &tracker.invalidated_alias_arrays,
                                tracker.hops,
                                false,
                            )
                        })
                        .collect();
                    let stage_ops: Vec<(Vec<PathStep>, WriteKind, bool)> = resolved_dels
                        .into_iter()
                        .map(|p| (p, WriteKind::Del, false))
                        .collect();
                    let removals = tracker.apply_stage(&stage_ops);
                    if !work_desynced {
                        apply_dels_to_work_tree(&mut work, &removals, &redirected_dels);
                    }
                    if cur_value
                        .as_mut()
                        .is_some_and(|v| !apply_dels_to_owned_value(v, &removals, &redirected_dels))
                    {
                        cur_value = None;
                    }
                    if !removals.is_empty() {
                        del_stages.insert(stage_idx, DelStageEffect::Known(removals));
                    }
                }
            }
            AliasMarkStage::UnknownDel => {
                tracker.invalidate_all();
                work_desynced = true;
                cur_value = None;
                del_stages.insert(stage_idx, DelStageEffect::Unknown(None));
            }
            AliasMarkStage::Other => {
                tracker.invalidate_all();
                work_desynced = true;
                cur_value = None;
            }
        }
    }

    for assign in assigns {
        let mut surviving_paths: Vec<Vec<PathStep>> = Vec::with_capacity(assign.lhs_targets.len());
        for target in assign.lhs_targets {
            let Some(mut path) = target else {
                continue;
            };
            let mut ok = true;
            for (_, effect) in del_stages.range((assign.stage + 1)..) {
                match shift_through_del_effect(&path, effect, false) {
                    Shifted::Path(shifted) => path = shifted,
                    Shifted::Removed | Shifted::Unknown => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                surviving_paths.push(path);
            }
        }

        let tree_targets: Vec<Vec<TreeStep<'_>>> = surviving_paths
            .iter()
            .filter_map(|p| path_steps_to_tree_steps(p))
            .collect();
        if !tree_targets.is_empty() {
            apply_resolved_alias_marks(
                &tree_targets,
                assign.targets_len,
                assign.source.as_ref(),
                assign.slots.as_deref(),
                assign.clear_descendants,
                tree,
            );
        }
    }
}

/// Whether `expr` contains an unconditional non-root self-deleting `Expr::Update` that
/// [`collect_write_targets`] already records as `WriteKind::Del` (#8462).
fn has_unconditional_self_deleting_update(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Update { path, filter }
                if is_non_root_update_del_path(path) && is_self_deleting_update_filter(filter)
        )
    })
}

/// Replay runtime self-delete [`jq::RemovalOp`] batches from `with` / `|=` updates onto a
/// cloned `(pristine_value, pristine_tree)` pair before positional [`reconcile_presentation`]
/// runs (#8462), so surviving elements keep their exact comments, styles, anchors, and aliases.
fn apply_self_delete_batches(
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    batches: &[Vec<jq::RemovalOp>],
) -> Option<(OwnedValue, CommentTree)> {
    fn owned_path_to_path_steps(path: &[OwnedValue]) -> Option<Vec<PathStep>> {
        path.iter()
            .map(|step| match step {
                OwnedValue::String(k) => Some(PathStep::Key(k.as_str().to_string())),
                OwnedValue::Int(i) => (*i >= 0).then_some(PathStep::Index(*i)),
                _ => None,
            })
            .collect()
    }

    let mut value = pristine_value.clone();
    let mut tree = pristine_tree.clone();
    for ops in batches {
        let mut next = value.clone();
        let mut targets = Vec::new();
        for op in ops {
            match op {
                jq::RemovalOp::ArrayIndices(container, indices) => {
                    let base = owned_path_to_path_steps(container)?;
                    let OwnedValue::Array(arr) = read_owned_at(&next, &base)? else {
                        return None;
                    };
                    let len = arr.len();
                    if indices.iter().any(|&slot| slot >= len) {
                        return None;
                    }
                    for &slot in indices.iter().rev() {
                        let mut path = base.clone();
                        path.push(PathStep::Index(slot as i64));
                        del_owned_at(&mut next, &path)?;
                    }
                    for &slot in indices {
                        let mut path = base.clone();
                        path.push(PathStep::Index(slot as i64));
                        targets.push(WriteTarget {
                            path,
                            kind: WriteKind::Del,
                            fresh: false,
                            copies: false,
                            stage: 0,
                            array_shape: ArrayWriteShape::None,
                            literal_keys: None,
                            spelled_keys: Vec::new(),
                        });
                    }
                }
                jq::RemovalOp::ObjectKeys(container, keys) => {
                    let base = owned_path_to_path_steps(container)?;
                    let OwnedValue::Object(map) = read_owned_at(&next, &base)? else {
                        return None;
                    };
                    if keys.iter().any(|key| !map.contains_key(key.as_str())) {
                        return None;
                    }
                    for key in keys {
                        let mut path = base.clone();
                        path.push(PathStep::Key(key.clone()));
                        del_owned_at(&mut next, &path)?;
                        targets.push(WriteTarget {
                            path,
                            kind: WriteKind::Del,
                            fresh: false,
                            copies: false,
                            stage: 0,
                            array_shape: ArrayWriteShape::None,
                            literal_keys: None,
                            spelled_keys: Vec::new(),
                        });
                    }
                }
                jq::RemovalOp::Root
                | jq::RemovalOp::MergeCleared(_)
                | jq::RemovalOp::MergeListIndices(..) => return None,
            }
        }
        if !targets.is_empty() {
            tree = reconcile_presentation(&value, &tree, &next, &targets);
            value = next;
        }
    }
    Some((value, tree))
}

/// Restore anchor/alias marks on a positionally reconciled [`CommentTree`] when `alias_identity`
/// rebased tracked groups past a non-static deletion (e.g.
/// `with(.l[]; select(length == 3) | del(.[1:])) | .l[0][0] = 99`) that
/// [`reconcile_presentation_by_stage`] could not replay statically (#8462).
fn restore_rebased_alias_marks(
    expr: &Expr,
    value: &OwnedValue,
    pristine_tree: &CommentTree,
    comments: &mut CommentTree,
    rebased_groups: &[alias_identity::RebasedAliasGroup],
) {
    fn owned_path_to_tree_steps(path: &[OwnedValue]) -> Option<Vec<TreeStep<'_>>> {
        path.iter()
            .map(|step| match step {
                OwnedValue::String(k) => Some(TreeStep::Key(k.as_str())),
                OwnedValue::Int(i) => usize::try_from(*i).ok().map(TreeStep::Index),
                _ => None,
            })
            .collect()
    }

    fn owned_value_at_path<'a>(
        mut cur: &'a OwnedValue,
        path: &[OwnedValue],
    ) -> Option<&'a OwnedValue> {
        for step in path {
            cur = match (cur, step) {
                (OwnedValue::Object(map), OwnedValue::String(k)) => map.get(k.as_str())?,
                (OwnedValue::Array(arr), OwnedValue::Int(i)) => {
                    arr.get(usize::try_from(*i).ok()?)?
                }
                _ => return None,
            };
        }
        Some(cur)
    }

    fn path_matches_owned(steps: &[PathStep], path: &[OwnedValue]) -> bool {
        steps.len() == path.len()
            && steps.iter().zip(path.iter()).all(|(s, p)| match (s, p) {
                (PathStep::Key(k), OwnedValue::String(s)) => k == s.as_str(),
                (PathStep::Index(i), OwnedValue::Int(idx)) => *i >= 0 && *i == *idx,
                _ => false,
            })
    }

    fn collect_direct_literal_assigns(
        expr: &Expr,
        after_update: &mut bool,
        out: &mut Vec<Vec<PathStep>>,
    ) {
        match strip_parens(expr) {
            Expr::Pipe(stages) => {
                for stage in stages {
                    collect_direct_literal_assigns(stage, after_update, out);
                }
            }
            Expr::Update { .. } => {
                *after_update = true;
            }
            Expr::Assign { path, value }
                if *after_update && (is_closed_literal(value) || builds_bool(value)) =>
            {
                let mut steps = Vec::new();
                if static_path_steps(path, &mut steps) {
                    out.push(steps);
                }
            }
            _ => {}
        }
    }

    let mut direct_assigns = Vec::new();
    let mut after_update = false;
    collect_direct_literal_assigns(expr, &mut after_update, &mut direct_assigns);

    // First pass: clear stale anchor declarations left at old indices when an anchor shifted, so
    // they do not collide with another surviving node moving into that slot.
    for group in rebased_groups {
        if group.pristine_def == group.def {
            continue;
        }
        let Some(orig_steps) = owned_path_to_tree_steps(&group.pristine_def) else {
            continue;
        };
        let Some(anchor_name) = comment_tree_at_path(pristine_tree, &orig_steps).and_then(|node| {
            match node.anchor_mark() {
                Some(AnchorMark::Declares(name)) => Some(name.as_str()),
                _ => None,
            }
        }) else {
            continue;
        };
        if let Some(node) = comment_tree_at_path_mut(comments, &orig_steps) {
            if matches!(node.anchor_mark(), Some(AnchorMark::Declares(name)) if name == anchor_name)
            {
                node.meta_mut().anchor = None;
            }
        }
    }

    // Second pass: restore shifted anchor declarations (preserving container style) and surviving
    // alias marks at their post-rebase positions whenever the live values still agree.
    for group in rebased_groups {
        let Some(orig_steps) = owned_path_to_tree_steps(&group.pristine_def) else {
            continue;
        };
        let Some(pristine_def_node) = comment_tree_at_path(pristine_tree, &orig_steps) else {
            continue;
        };
        let Some(AnchorMark::Declares(anchor_name)) = pristine_def_node.anchor_mark() else {
            continue;
        };
        let Some(def_val) = owned_value_at_path(value, &group.def) else {
            continue;
        };
        if group.pristine_def != group.def {
            if let Some(def_steps) = owned_path_to_tree_steps(&group.def) {
                if let Some(node) = comment_tree_at_path_or_create_mut(comments, &def_steps) {
                    node.meta_mut().anchor = Some(AnchorMark::Declares(anchor_name.clone()));
                    if node.meta().style.is_empty() && !pristine_def_node.meta().style.is_empty() {
                        node.meta_mut().style = pristine_def_node.meta().style;
                    }
                }
            }
        }
        for alias_path in &group.aliases {
            let Some(alias_steps) = owned_path_to_tree_steps(alias_path) else {
                continue;
            };
            if direct_assigns
                .iter()
                .any(|assigned| path_matches_owned(assigned, alias_path))
            {
                if let Some(node) = comment_tree_at_path_mut(comments, &alias_steps) {
                    node.meta_mut().clear_alias_mark();
                    node.meta_mut().style = "";
                }
                continue;
            }
            if owned_value_at_path(value, alias_path) != Some(def_val) {
                continue;
            }
            if let Some(node) = comment_tree_at_path_or_create_mut(comments, &alias_steps) {
                if !matches!(node.anchor_mark(), Some(AnchorMark::Declares(_))) {
                    node.meta_mut().anchor = Some(AnchorMark::Aliases(anchor_name.clone()));
                }
            }
        }
    }
}

/// Propagate an alias mark through a plain assignment whose value is a
/// static read of an aliased node (#2497, split from #1351's "case 2"):
/// real `yq` prints `c: *x` for `.c = .b` when the source has `b: *x`,
/// because go-yaml's `Set` copies the RHS node's `Kind`/`Tag`/`Value`
/// wholesale, and an alias node's `Kind` says "I am an alias" — so the
/// destination becomes an alias node too. `reconcile_presentation_at_depth`
/// has no notion of a write's *source* path (it only diffs pristine vs.
/// result value shape at matching keys/indices), so a key that's brand new
/// in the result — `.c` did not exist before this write — gets
/// `CommentTree::empty()` and never had a chance to pick up `.b`'s mark on
/// its own.
///
/// Walks `expr`'s assignment stages in order, mutating `tree` — the
/// already-[`reconcile_presentation`]d tree for one result document — as it
/// goes, rather than reading a separate pristine snapshot: for every path
/// this pass hasn't touched yet, `tree` already agrees with the pristine
/// tree exactly (`reconcile_presentation_at_depth`'s "both scalars: mark
/// survives" rule), and for a path an *earlier* stage in this same chain
/// just wrote to (`.c` in `.c = .b | .d = .c`), `tree` holds the fresher
/// answer pristine never had at all. Reading `tree` uniformly is therefore
/// both simpler and gives the chain case exactly the "second stage sees the
/// first stage's mark" behaviour it needs, with no separate fallback logic.
/// When `expr` mixes assignments with `del` / `delpaths`,
/// [`propagate_assign_alias_marks_with_dels`] resolves each stage against its
/// own array lengths and rebases coordinates past later deletions (#8834).
///
/// Each target node is updated **in place** (`meta_mut().anchor = ...`),
/// never replaced wholesale — a plain assignment overwrites a go-yaml
/// node's `Value`/`Kind`/`Tag`, but its comment and style live in
/// succinctly's own side-tree, not on that node, and real yq keeps a
/// target's trailing comment across a write that turns it into an alias
/// (`c: 2 # keep` + `.c = .b` -> `c: *x # keep`, verified against the
/// pinned binary) exactly as it does for any other scalar overwrite.
///
/// The mark only ever moves the two ways a plain `=` can actually leave it:
///
/// - **Set to `Aliases(name)`** when `value` is [`static_nav_steps`] and its
///   current mark is `Aliases(name)` — copying `.b`'s alias onto `.c`.
/// - **Cleared to `None`**, but *only* if the target already carried an
///   `Aliases` mark, whenever `value` is anything else: not static
///   navigation at all (`.c = (.b + 1)`, rule 4(b) — see the entry this
///   issue adds to `docs/compliance/yq/limitations.md`), or static
///   navigation to a plain value or an anchor *declaration*
///   (`.c = .a`). A plain `=` always replaces the target's node wholesale,
///   so a stale `Aliases` mark left over from an earlier stage in the same
///   chain (`.c = .b | .c = 1`) or from the target's own pristine value
///   (`.b = 1` on `b: *x`) must not survive just because the write happens
///   to leave the value looking unchanged. A `Declares` mark is never
///   touched by this arm — `.a = 5` on `a: &x 1` keeps `&x` (the
///   declaration's own identity persists across a value-only overwrite,
///   matching real yq) — only `Aliases` is ever this pass's to clear.
///
/// [`enforce_anchor_soundness`], run after this pass, is what decides
/// whether a surviving `Aliases` mark is actually safe to keep: writing an
/// alias *onto* the very node that declares its own anchor destroys the
/// only remaining declaration, so `.a = .b` on `a: &x 1\nb: *x` comes out
/// of this pass with both `.a` and `.b` marked `Aliases(x)` and no
/// `Declares` left anywhere — `enforce_anchor_soundness` then drops both
/// (rule 4(a), `a: 1` / `b: 1`, recorded in
/// `docs/compliance/yq/limitations.md` next to the `del(.a)` example).
fn propagate_assign_alias_marks(
    expr: &Expr,
    value: &OwnedValue,
    pristine: Option<(&OwnedValue, &CommentTree)>,
    alias_groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    tree: &mut CommentTree,
) {
    if let Some((pristine_value, pristine_tree)) = pristine {
        if let Some(all_stages) = collect_alias_mark_stages(expr) {
            if all_stages
                .iter()
                .any(|s| matches!(s, AliasMarkStage::Del(_) | AliasMarkStage::UnknownDel))
            {
                propagate_assign_alias_marks_with_dels(
                    all_stages,
                    pristine_value,
                    pristine_tree,
                    alias_groups,
                    tree,
                );
                return;
            }
            if all_stages
                .iter()
                .any(|s| matches!(s, AliasMarkStage::CompoundAssign(..)))
            {
                propagate_assign_alias_marks_with_compound(
                    all_stages,
                    pristine_value,
                    pristine_tree,
                    tree,
                );
                return;
            }
        }
    }
    let pristine = pristine.map(|(_, tree)| tree);
    let Some(stages) = collect_assign_chain(expr) else {
        return;
    };
    // A negative index (`.a[-1] = .a[0]`) counts from the end of an array a write to an existing
    // element leaves as long as it was, so a lone plain assignment resolves it against the
    // finished value. With more stages a later write may have grown the array (#5407).
    // A spelled key (#7999) names a field or a slot by the kind of node it indexes, which a later
    // write rarely changes, so it is resolved against the finished value in every stage.
    let resolve = stages.len() == 1 && is_plain_assign_chain(expr);
    for (stage, (path_expr, value_expr)) in stages.into_iter().enumerate() {
        let resolved = if resolve {
            resolve_static_steps(path_expr, value, false)
        } else {
            resolve_spelled_brackets(path_expr, value, false)
        };
        let path_expr = resolved.as_ref().unwrap_or(path_expr);
        let Some(targets) = static_nav_targets(path_expr, false) else {
            continue;
        };
        // The source is read before any target is written: `(.c, .d) = .c` must copy the
        // mark `.c` held going in. A negative index counts from the end of the node's array
        // (#2505), which only the tree can say, so the source walks the tree rather than a
        // path ([`static_nav_steps`] declines `.[-1]`).
        // The first stage reads the document as it came in, so a target that replaces the node
        // it reads (`.b = [.b]`) still finds the source's mark there (#6716); a later stage
        // reads what an earlier one wrote.
        let reading = pristine.filter(|_| stage == 0);
        let targets_len = targets.len();
        apply_alias_marks_to_targets(&targets, targets_len, reading, value_expr, tree);
    }
}

/// The value `expr` reads from `node` when `expr` is static navigation, mirroring [`nav_node`]
/// over an [`OwnedValue`] so negative indices and spelled keys resolve against the stage's value.
fn nav_owned_value<'v>(node: &'v OwnedValue, expr: &Expr) -> Option<&'v OwnedValue> {
    match expr {
        Expr::Field(name) => match node {
            OwnedValue::Object(fields) => fields.get(name.as_str()),
            _ => None,
        },
        Expr::Index { idx, .. } => match node {
            OwnedValue::Array(items) => items.get(resolved_index(*idx, items.len())?),
            _ => None,
        },
        Expr::IndexExpr { .. } => {
            let (target, name, idx) = match expr.literal_bracket_key() {
                Some((target, name)) => (target, name, None),
                None => {
                    let (target, idx, text) = expr.spelled_int_bracket()?;
                    (target, text, Some(idx))
                }
            };
            let base = if matches!(target, Expr::Identity) {
                node
            } else {
                nav_owned_value(node, target)?
            };
            match (base, idx) {
                (OwnedValue::Object(fields), _) => fields.get(name),
                (OwnedValue::Array(..), Some(idx)) => nav_owned_value(base, &Expr::index(idx)),
                _ => None,
            }
        }
        Expr::Paren(inner) | Expr::Optional(inner) => nav_owned_value(node, inner),
        Expr::Pipe(stages) => stages
            .iter()
            .try_fold(node, |current, stage| nav_owned_value(current, stage)),
        _ => None,
    }
}

/// Evaluate an assignment RHS statically against `cur` when it is a closed literal, static read,
/// or container construction of those; `None` for any computed expression.
fn eval_static_rhs_owned(cur: &OwnedValue, expr: &Expr) -> Option<OwnedValue> {
    match expr {
        Expr::Paren(inner) | Expr::Optional(inner) => eval_static_rhs_owned(cur, inner),
        _ if is_closed_literal(expr) => evaluate_input_quiet(&OwnedValue::Null, expr)?
            .into_iter()
            .last(),
        Expr::Array(inner) => {
            let items: Vec<OwnedValue> = array_literal_items(inner)
                .into_iter()
                .map(|item| eval_static_rhs_owned(cur, item))
                .collect::<Option<_>>()?;
            Some(OwnedValue::Array(items.into()))
        }
        Expr::Object(entries) => {
            let mut map = IndexMap::with_capacity(entries.len());
            for entry in entries {
                let ObjectKey::Literal(key) = &entry.key else {
                    return None;
                };
                map.insert(key.clone(), eval_static_rhs_owned(cur, &entry.value)?);
            }
            Some(OwnedValue::Object(map.into()))
        }
        _ => nav_owned_value(cur, expr).cloned(),
    }
}

/// Combine `held` and `rhs` under yq's `+=` or `-=` for stage tracking (#5249).
fn apply_compound_op_owned(
    op: &AssignOp,
    held: Option<&OwnedValue>,
    rhs: &OwnedValue,
) -> Option<OwnedValue> {
    if held.is_none_or(OwnedValue::is_null) {
        return matches!(op, AssignOp::Add | AssignOp::Sub).then(|| rhs.clone());
    }
    let left = held?;
    let as_int = |v: &OwnedValue| match v {
        OwnedValue::Int(n) | OwnedValue::NumberLiteral(NumberRepr::Int(n), _) => Some(*n),
        _ => None,
    };
    match op {
        AssignOp::Add => match (left, rhs) {
            (OwnedValue::Array(a), OwnedValue::Array(b)) => Some(OwnedValue::Array(
                a.iter().chain(b.iter()).cloned().collect::<Vec<_>>().into(),
            )),
            (OwnedValue::Array(a), r) if r.is_null() => Some(OwnedValue::Array(a.clone())),
            (OwnedValue::Array(a), r) => {
                let mut out: Vec<OwnedValue> = a.iter().cloned().collect();
                out.push(r.clone());
                Some(OwnedValue::Array(out.into()))
            }
            (OwnedValue::Object(l), OwnedValue::Object(r)) => {
                let mut merged = l.clone();
                for (key, value) in r {
                    merged.insert_shared(succinctly::jq::SharableString::from(key), value.clone());
                }
                Some(OwnedValue::Object(merged))
            }
            (OwnedValue::String(l), OwnedValue::String(r)) => Some(OwnedValue::String(
                format!("{}{}", l.as_str(), r.as_str()).into(),
            )),
            _ => Some(OwnedValue::Int(as_int(left)?.wrapping_add(as_int(rhs)?))),
        },
        AssignOp::Sub => Some(OwnedValue::Int(as_int(left)?.wrapping_sub(as_int(rhs)?))),
        _ => None,
    }
}

fn advance_owned_assign(
    cur: &mut OwnedValue,
    targets: &[Vec<PathStep>],
    value_expr: &Expr,
) -> bool {
    let Some(rhs) = eval_static_rhs_owned(cur, value_expr) else {
        return false;
    };
    for target in targets {
        if set_owned_at(cur, target, rhs.clone()).is_none() {
            return false;
        }
    }
    true
}

fn advance_owned_compound(
    cur: &mut OwnedValue,
    op: &AssignOp,
    targets: &[Vec<PathStep>],
    value_expr: &Expr,
) -> bool {
    let Some(rhs) = eval_static_rhs_owned(cur, value_expr) else {
        return false;
    };
    let updates: Option<Vec<OwnedValue>> = targets
        .iter()
        .map(|target| apply_compound_op_owned(op, read_owned_at(cur, target), &rhs))
        .collect();
    let Some(updates) = updates else {
        return false;
    };
    for (target, next_val) in targets.iter().zip(updates) {
        if set_owned_at(cur, target, next_val).is_none() {
            return false;
        }
    }
    true
}

fn apply_dels_to_owned_value(
    cur: &mut OwnedValue,
    stage_removals: &[StageRemovals],
    redirected_dels: &[Vec<PathStep>],
) -> bool {
    if redirected_dels.iter().any(Vec::is_empty) {
        *cur = OwnedValue::Null;
        return true;
    }
    let mut key_dels: Vec<&[PathStep]> = redirected_dels
        .iter()
        .filter(|path| matches!(path.last(), Some(PathStep::Key(_))))
        .map(Vec::as_slice)
        .collect();
    key_dels.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for path in key_dels {
        if del_owned_at(cur, path).is_none() {
            return false;
        }
    }
    for (array, removed) in stage_removals.iter().rev() {
        for &slot in removed.iter().rev() {
            let mut path = array.clone();
            path.push(PathStep::Index(slot));
            if del_owned_at(cur, &path).is_none() {
                return false;
            }
        }
    }
    true
}

/// One alias-mark update produced by a `+=` or `-=` stage (#5249).
struct CompoundAliasWrite {
    target: Vec<PathStep>,
    source: Option<CommentTree>,
    slots: Option<Vec<(Vec<PathStep>, CommentTree)>>,
    clear_if_none: bool,
}

/// Resolve the alias-mark updates a `+=` or `-=` stage performs on `targets` given the document
/// value (`stage_value`) and alias tree (`src_tree`) as the stage finds them (#5249):
///
/// - Into an absent or `null` target (`+=` or `-=`): behaves as a copy of the source node (scalar
///   or container alias, container holding aliases, or construction).
/// - Onto an existing sequence (`+=`): appends a non-array/non-null alias or object holding
///   aliases at `items.len()`, or shifts the alias elements of an appended sequence/array
///   construction onto `items.len() + i`.
/// - Onto an existing mapping (`+=`): merges each field's alias marks from a non-alias mapping
///   source or object construction onto the target key (clearing stale aliases on overwritten keys).
/// - Any other target computes a value with no new alias marks.
fn resolve_compound_alias_writes(
    op: &AssignOp,
    targets: &[Vec<PathStep>],
    value_expr: &Expr,
    stage_value: &OwnedValue,
    src_tree: &CommentTree,
) -> Vec<CompoundAliasWrite> {
    let source = nav_node(src_tree, value_expr);
    let read = nav_owned_value(stage_value, value_expr);
    let slots: Option<Vec<(Vec<PathStep>, CommentTree)>> =
        construction_alias_slots(src_tree, value_expr).map(|found| {
            found
                .into_iter()
                .map(|(steps, node)| (tree_steps_to_path_steps(&steps), node.clone()))
                .collect()
        });
    let rhs_stripped = strip_parens(value_expr);
    let mut out = Vec::new();
    for target in targets {
        let held = read_owned_at(stage_value, target);
        if held.is_none_or(OwnedValue::is_null) {
            if let Some(slots) = &slots {
                out.push(CompoundAliasWrite {
                    target: target.clone(),
                    source: None,
                    slots: Some(slots.clone()),
                    clear_if_none: false,
                });
            } else if let Some(src) = source.filter(|node| contains_alias_mark(node)) {
                out.push(CompoundAliasWrite {
                    target: target.clone(),
                    source: Some(src.clone()),
                    slots: None,
                    clear_if_none: false,
                });
            }
            continue;
        }
        if !matches!(op, AssignOp::Add) {
            continue;
        }
        match held {
            Some(OwnedValue::Array(items)) => {
                let base = items.len();
                if let Some(slots) = &slots {
                    match rhs_stripped {
                        Expr::Array(_) => {
                            for (rel, node) in slots {
                                let Some((PathStep::Index(i), rest)) = rel.split_first() else {
                                    continue;
                                };
                                let Ok(u) = usize::try_from(*i) else {
                                    continue;
                                };
                                let mut full = target.clone();
                                full.push(PathStep::Index((base + u) as i64));
                                full.extend_from_slice(rest);
                                out.push(CompoundAliasWrite {
                                    target: full,
                                    source: Some(node.clone()),
                                    slots: None,
                                    clear_if_none: false,
                                });
                            }
                        }
                        Expr::Object(_) => {
                            let mut full = target.clone();
                            full.push(PathStep::Index(base as i64));
                            out.push(CompoundAliasWrite {
                                target: full,
                                source: None,
                                slots: Some(slots.clone()),
                                clear_if_none: false,
                            });
                        }
                        _ => {}
                    }
                } else if let (Some(src), Some(read_val)) = (source, read) {
                    if src.alias_name().is_some() {
                        // A sequence alias concatenates in jq/succinctly's model, and null is a
                        // no-op on a sequence; scalars and mappings append as one element at `base`.
                        if !matches!(read_val, OwnedValue::Array(_)) && !read_val.is_null() {
                            let mut full = target.clone();
                            full.push(PathStep::Index(base as i64));
                            out.push(CompoundAliasWrite {
                                target: full,
                                source: Some(src.clone()),
                                slots: None,
                                clear_if_none: false,
                            });
                        }
                    } else if matches!(read_val, OwnedValue::Array(_)) {
                        if let CommentTree::Array(_, src_items) = src {
                            for (i, item) in src_items.iter().enumerate() {
                                if contains_alias_mark(item) {
                                    let mut full = target.clone();
                                    full.push(PathStep::Index((base + i) as i64));
                                    out.push(CompoundAliasWrite {
                                        target: full,
                                        source: Some(item.clone()),
                                        slots: None,
                                        clear_if_none: false,
                                    });
                                }
                            }
                        }
                    } else if matches!(read_val, OwnedValue::Object(_)) && contains_alias_mark(src)
                    {
                        let mut full = target.clone();
                        full.push(PathStep::Index(base as i64));
                        out.push(CompoundAliasWrite {
                            target: full,
                            source: Some(src.clone()),
                            slots: None,
                            clear_if_none: false,
                        });
                    }
                }
            }
            Some(OwnedValue::Object(_)) => {
                if let Some(slots) = &slots {
                    if let Expr::Object(entries) = rhs_stripped {
                        for entry in entries {
                            if let ObjectKey::Literal(key) = &entry.key {
                                let mut full = target.clone();
                                full.push(PathStep::Key(key.clone()));
                                out.push(CompoundAliasWrite {
                                    target: full,
                                    source: None,
                                    slots: None,
                                    clear_if_none: true,
                                });
                            }
                        }
                        for (rel, node) in slots {
                            let mut full = target.clone();
                            full.extend_from_slice(rel);
                            out.push(CompoundAliasWrite {
                                target: full,
                                source: Some(node.clone()),
                                slots: None,
                                clear_if_none: false,
                            });
                        }
                    }
                } else if let Some(OwnedValue::Object(read_fields)) = read {
                    let src_fields = match source {
                        Some(CommentTree::Object(_, fields, _))
                            if source.and_then(CommentTree::alias_name).is_none() =>
                        {
                            Some(fields)
                        }
                        _ => None,
                    };
                    for (key, _) in read_fields {
                        let mut full = target.clone();
                        full.push(PathStep::Key(key.to_owned()));
                        let field = src_fields.and_then(|fields| fields.get(key));
                        let (field_source, clear_if_none) = match field {
                            Some(f) if contains_alias_mark(f) => (Some(f.clone()), false),
                            _ => (None, true),
                        };
                        out.push(CompoundAliasWrite {
                            target: full,
                            source: field_source,
                            slots: None,
                            clear_if_none,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn apply_compound_alias_writes(
    writes: &[CompoundAliasWrite],
    clear_descendants: bool,
    tree: &mut CommentTree,
) {
    for write in writes {
        let Some(steps) = path_steps_to_tree_steps(&write.target) else {
            continue;
        };
        let targets_len = usize::from(write.clear_if_none);
        apply_resolved_alias_marks(
            std::slice::from_ref(&steps),
            targets_len,
            write.source.as_ref(),
            write.slots.as_deref(),
            clear_descendants || write.clear_if_none,
            tree,
        );
    }
}

/// Whether `expr` contains a negative array index (direct or spelled).
fn has_negative_index(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| match e {
        Expr::Index { idx, .. } => *idx < 0,
        Expr::IndexExpr { .. } => e.spelled_int_bracket().is_some_and(|(_, idx, _)| idx < 0),
        _ => false,
    })
}

/// Resolve spelled keys and negative indices in every static-navigation leaf of `value_expr`
/// against `stage_value` so reads against `work` use the stage's true array lengths rather than
/// `work`'s potentially stale ones (#5249). When a negative index cannot be resolved (out of bounds
/// or `stage_value` is unknown), replace that leaf with `empty` so it reads no stale alias.
fn resolve_rhs_against_value(value_expr: &Expr, stage_value: Option<&OwnedValue>) -> Expr {
    rewrite_rhs_nav_expr(value_expr, &|leaf| {
        let resolved = stage_value.and_then(|v| resolve_static_steps(leaf, v, false));
        let candidate = resolved.as_ref().unwrap_or(leaf);
        if has_negative_index(candidate) {
            Some(Expr::Builtin(Builtin::Empty))
        } else {
            resolved
        }
    })
}

/// [`propagate_assign_alias_marks`] for a chain that includes one or more `+=`/`-=` stages and no
/// `del` (#5249): replays alias marks and document values in stage order so each `+=`/`-=` knows
/// whether its target was absent, `null`, a sequence or a mapping when that stage ran, and later
/// stages see the marks earlier ones placed or cleared.
fn propagate_assign_alias_marks_with_compound(
    stages: Vec<AliasMarkStage<'_>>,
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    tree: &mut CommentTree,
) {
    if let [AliasMarkStage::CompoundAssign(op, path_expr, value_expr)] = stages.as_slice() {
        let resolved_path = resolve_static_steps(path_expr, pristine_value, false);
        let path_expr = resolved_path.as_ref().unwrap_or(path_expr);
        let Some(targets) = static_nav_targets(path_expr, false) else {
            return;
        };
        let path_targets: Vec<Vec<PathStep>> = targets
            .iter()
            .map(|steps| tree_steps_to_path_steps(steps))
            .collect();
        let writes = resolve_compound_alias_writes(
            op,
            &path_targets,
            value_expr,
            pristine_value,
            pristine_tree,
        );
        apply_compound_alias_writes(&writes, false, tree);
        return;
    }

    let mut cur_value: Option<OwnedValue> = Some(pristine_value.clone());
    let mut work = pristine_tree.clone();
    let mut work_desynced = false;

    for stage in stages {
        match stage {
            AliasMarkStage::Assign(path_expr, value_expr) => {
                let resolved_path = cur_value
                    .as_ref()
                    .and_then(|v| resolve_static_steps(path_expr, v, false))
                    .or_else(|| resolve_spelled_brackets(path_expr, pristine_value, false));
                let path_expr = resolved_path.as_ref().unwrap_or(path_expr);
                let Some(targets) = static_nav_targets(path_expr, false) else {
                    cur_value = None;
                    work_desynced = true;
                    continue;
                };
                let targets_len = targets.len();
                let resolved_rhs = resolve_rhs_against_value(value_expr, cur_value.as_ref());
                let (source, slots) = if !work_desynced {
                    let source = last_read_node(&work, &resolved_rhs)
                        .filter(|node| contains_alias_mark(node))
                        .cloned();
                    let slots: Option<Vec<(Vec<PathStep>, CommentTree)>> =
                        construction_alias_slots(&work, &resolved_rhs).map(|found| {
                            found
                                .into_iter()
                                .map(|(steps, node)| {
                                    (tree_steps_to_path_steps(&steps), node.clone())
                                })
                                .collect()
                        });
                    (source, slots)
                } else if !is_rhs_tree_read(value_expr) {
                    (None, None)
                } else {
                    cur_value = None;
                    continue;
                };
                if !work_desynced {
                    apply_resolved_alias_marks(
                        &targets,
                        targets_len,
                        source.as_ref(),
                        slots.as_deref(),
                        true,
                        &mut work,
                    );
                }
                apply_resolved_alias_marks(
                    &targets,
                    targets_len,
                    source.as_ref(),
                    slots.as_deref(),
                    false,
                    tree,
                );
                let path_targets: Vec<Vec<PathStep>> = targets
                    .iter()
                    .map(|steps| tree_steps_to_path_steps(steps))
                    .collect();
                if cur_value
                    .as_mut()
                    .is_some_and(|v| !advance_owned_assign(v, &path_targets, value_expr))
                {
                    cur_value = None;
                }
            }
            AliasMarkStage::CompoundAssign(op, path_expr, value_expr) => {
                let Some(mut v) = cur_value.take() else {
                    work_desynced = true;
                    continue;
                };
                let resolved_path = resolve_static_steps(path_expr, &v, false);
                let path_expr = resolved_path.as_ref().unwrap_or(path_expr);
                let Some(targets) = static_nav_targets(path_expr, false) else {
                    work_desynced = true;
                    continue;
                };
                let path_targets: Vec<Vec<PathStep>> = targets
                    .iter()
                    .map(|steps| tree_steps_to_path_steps(steps))
                    .collect();
                if !work_desynced {
                    let resolved_rhs = resolve_rhs_against_value(value_expr, Some(&v));
                    let writes =
                        resolve_compound_alias_writes(op, &path_targets, &resolved_rhs, &v, &work);
                    apply_compound_alias_writes(&writes, true, &mut work);
                    apply_compound_alias_writes(&writes, false, tree);
                }
                if advance_owned_compound(&mut v, op, &path_targets, value_expr) {
                    cur_value = Some(v);
                }
            }
            AliasMarkStage::Other | AliasMarkStage::Del(_) | AliasMarkStage::UnknownDel => {
                cur_value = None;
                work_desynced = true;
            }
        }
    }
}

/// The node an assignment's right side leaves in its target, when it is static navigation or a
/// comma of it: a target takes each result in turn, so the last member that names a node wins
/// and one that names none (a key the tree lacks) is skipped (`.c = (.a, .b)` keeps `.b`'s alias,
/// #5249). `None` for a comma with a member that is not static navigation.
fn last_read_node<'t>(node: &'t CommentTree, expr: &Expr) -> Option<&'t CommentTree> {
    match expr {
        Expr::Paren(inner) => last_read_node(node, inner),
        Expr::Comma(items) => items.iter().rev().find_map(|item| {
            match last_read_node(node, item) {
                Some(found) => Some(Some(found)),
                // An absent static read yields nothing; anything else is not known.
                None if is_static_read(item) => None,
                None => Some(None),
            }
        })?,
        _ => nav_node(node, expr),
    }
}

/// Whether `expr` is static navigation, or a comma or parenthesis of it.
fn is_static_read(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => is_static_read(inner),
        Expr::Comma(items) => items.iter().all(is_static_read),
        // `nav_node` also reads a negative index, which `static_nav_steps` declines, and a spelled
        // integer key, which only the node can name (#7999).
        Expr::Index { .. } => true,
        _ => match expr.spelled_int_bracket() {
            Some((target, ..)) => matches!(target, Expr::Identity) || is_static_read(target),
            None => static_nav_steps(expr).is_some(),
        },
    }
}

/// The node `expr` reads from `node` when `expr` is static navigation, like [`static_nav_steps`]
/// but walking the comment tree itself so a negative index can count from the end of the array
/// it lands on (`.b[-1]`, #2505).
fn nav_node<'t>(node: &'t CommentTree, expr: &Expr) -> Option<&'t CommentTree> {
    match expr {
        Expr::Field(name) => match node {
            CommentTree::Object(_, fields, _) => fields.get(name.as_str()),
            _ => None,
        },
        Expr::Index { idx, .. } => match node {
            CommentTree::Array(_, items) => {
                let i = match usize::try_from(*idx) {
                    Ok(i) => i,
                    Err(_) => items
                        .len()
                        .checked_sub(usize::try_from(idx.unsigned_abs()).ok()?)?,
                };
                items.get(i)
            }
            _ => None,
        },
        Expr::IndexExpr { .. } => {
            // #7999: a spelled integer key is the field of its text on a mapping and the index of
            // its value on a sequence.
            let (target, name, idx) = match expr.literal_bracket_key() {
                Some((target, name)) => (target, name, None),
                None => {
                    let (target, idx, text) = expr.spelled_int_bracket()?;
                    (target, text, Some(idx))
                }
            };
            let base = if matches!(target, Expr::Identity) {
                node
            } else {
                nav_node(node, target)?
            };
            match (base, idx) {
                (CommentTree::Object(_, fields, _), _) => fields.get(name),
                (CommentTree::Array(..), Some(idx)) => nav_node(base, &Expr::index(idx)),
                _ => None,
            }
        }
        Expr::Paren(inner) | Expr::Optional(inner) => nav_node(node, inner),
        Expr::Pipe(stages) => stages
            .iter()
            .try_fold(node, |current, stage| nav_node(current, stage)),
        _ => None,
    }
}

/// The slots of a construction (`[.b, .c]`, `{"z": .b}`, nested) that hold a node with an alias
/// mark in `tree`: each slot's steps under the constructed value and the node it reads (#5249).
/// `None` when `expr` is not a construction, or when a member could yield a number of outputs the
/// slot index cannot be known for (`[.b[]]`, a dynamic key, a read of a key the tree lacks); a
/// literal fills a slot but carries no mark.
fn construction_alias_slots<'t, 'e>(
    tree: &'t CommentTree,
    expr: &'e Expr,
) -> Option<Vec<(Vec<TreeStep<'e>>, &'t CommentTree)>> {
    fn member<'t, 'e>(
        tree: &'t CommentTree,
        expr: &'e Expr,
        prefix: &[TreeStep<'e>],
        out: &mut Vec<(Vec<TreeStep<'e>>, &'t CommentTree)>,
    ) -> Option<()> {
        match expr {
            Expr::Paren(inner) => member(tree, inner, prefix, out),
            Expr::Array(_) | Expr::Object(_) => {
                out.extend(construction_alias_slots_under(tree, expr, prefix)?);
                Some(())
            }
            Expr::Literal(_) => Some(()),
            _ => {
                if let Some(src) = nav_node(tree, expr) {
                    if contains_alias_mark(src) {
                        out.push((prefix.to_vec(), src));
                    }
                    Some(())
                } else {
                    // An absent key read is empty in yq (`[.nope, .b]` has one element), so a
                    // member the tree cannot find shifts every slot after it: not known.
                    None
                }
            }
        }
    }
    fn construction_alias_slots_under<'t, 'e>(
        tree: &'t CommentTree,
        expr: &'e Expr,
        prefix: &[TreeStep<'e>],
    ) -> Option<Vec<(Vec<TreeStep<'e>>, &'t CommentTree)>> {
        let mut out = Vec::new();
        match expr {
            Expr::Paren(inner) => return construction_alias_slots_under(tree, inner, prefix),
            Expr::Array(inner) => {
                let items: &[Expr] = match &**inner {
                    Expr::Comma(items) => items,
                    one => std::slice::from_ref(one),
                };
                for (i, item) in items.iter().enumerate() {
                    let mut at = prefix.to_vec();
                    at.push(TreeStep::Index(i));
                    member(tree, item, &at, &mut out)?;
                }
            }
            Expr::Object(entries) => {
                for entry in entries {
                    let ObjectKey::Literal(key) = &entry.key else {
                        return None;
                    };
                    let mut at = prefix.to_vec();
                    at.push(TreeStep::Key(key.as_str()));
                    out.retain(|(path, _)| !path.starts_with(&at));
                    member(tree, &entry.value, &at, &mut out)?;
                }
            }
            _ => return None,
        }
        Some(out)
    }
    construction_alias_slots_under(tree, expr, &[])
}

/// [`static_nav_steps`] for an assignment's target, which may also be a comma of such paths
/// (`(.c, .d) = .b`, #2505): every branch names a node the write sets. For the comment and quoting
/// copy (`for_copy`), a literal branch names no path and is passed over, as yq's write passes over
/// it (`(.c, 1) = .b` sets `.c` alone, #8071); the alias passes take no such comma.
fn static_nav_targets(expr: &Expr, for_copy: bool) -> Option<Vec<Vec<TreeStep<'_>>>> {
    static_nav_targets_in(expr, for_copy, None)
}

/// [`static_nav_targets`], with a spelled integer key resolved against `doc` ([`static_nav_steps_in`]).
fn static_nav_targets_in<'e>(
    expr: &'e Expr,
    for_copy: bool,
    doc: Option<&OwnedValue>,
) -> Option<Vec<Vec<TreeStep<'e>>>> {
    match expr {
        Expr::Comma(items) => {
            let mut targets = Vec::with_capacity(items.len());
            for item in items {
                if !(for_copy && matches!(item, Expr::Literal(_))) {
                    targets.extend(static_nav_targets_in(item, for_copy, doc)?);
                }
            }
            Some(targets)
        }
        Expr::Paren(inner) => static_nav_targets_in(inner, for_copy, doc),
        _ => static_nav_steps_in(expr, doc).map(|steps| vec![steps]),
    }
}

/// Whether `node` or anything under it is an `*alias` reference.
fn contains_alias_mark(node: &CommentTree) -> bool {
    node.alias_name().is_some()
        || match node {
            CommentTree::Leaf(_) | CommentTree::Silent(_) => false,
            CommentTree::Array(_, items) => items.iter().any(contains_alias_mark),
            CommentTree::Object(_, fields, keys) => {
                fields.values().any(contains_alias_mark)
                    || keys
                        .values()
                        .any(|km| km.shadows().iter().any(contains_alias_mark))
            }
        }
}

/// Drop every `*alias` mark at or under `node`: the value a plain `=` replaced no longer holds
/// the node those marks named.
fn clear_alias_marks(node: &mut CommentTree) {
    if node.alias_name().is_some() {
        node.meta_mut().clear_alias_mark();
    }
    match node {
        CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
        CommentTree::Array(_, items) => items.iter_mut().for_each(clear_alias_marks),
        CommentTree::Object(_, fields, keys) => {
            fields.values_mut().for_each(clear_alias_marks);
            for km in keys.values_mut() {
                km.shadows_mut().iter_mut().for_each(clear_alias_marks);
            }
        }
    }
}

/// Copy each `*alias` mark under `src` onto the node at the same position under `dst`, growing
/// `dst` where the write left it without one. Marks only: the copy's comments and styles stay
/// whatever the reconciled tree gave it.
fn copy_alias_marks(src: &CommentTree, dst: &mut CommentTree) {
    if src.alias_name().is_some() {
        dst.meta_mut().copy_alias_from(src.meta());
    }
    match src {
        CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
        CommentTree::Array(_, items) => {
            for (i, item) in items.iter().enumerate() {
                if contains_alias_mark(item) {
                    if let Some(child) =
                        comment_tree_at_path_or_create_mut(dst, &[TreeStep::Index(i)])
                    {
                        copy_alias_marks(item, child);
                    }
                }
            }
        }
        CommentTree::Object(_, fields, keys) => {
            for (key, field) in fields.iter() {
                if contains_alias_mark(field) {
                    if let Some(child) =
                        comment_tree_at_path_or_create_mut(dst, &[TreeStep::Key(key.as_str())])
                    {
                        copy_alias_marks(field, child);
                    }
                }
            }
            for (key, km) in keys.iter() {
                for (ord, shadow) in km.shadows().iter().enumerate() {
                    if contains_alias_mark(shadow) {
                        if let Some(dst_shadow) = comment_tree_at_soundness_path_mut(
                            dst,
                            &[SoundnessStep::Shadow(key.as_str(), ord)],
                        ) {
                            copy_alias_marks(shadow, dst_shadow);
                        }
                    }
                }
            }
        }
    }
}

mod unbind;
use unbind::*;

/// `path` with each slice component and the index after it folded into the index of the element
/// they name (#8515): `path(.a[1:] | .[0])` is jq's `["a", {"start": 1, "end": null}, 0]`, and yq's
/// slice is a sequence of the original element nodes, so the element read is the node `.a[1]`,
/// which [`static_read_of`] copies as it copies `.c = .a[1]`. A slice of a slice narrows the
/// window it reads from. `None` when the path holds no slice, and when a slice is not followed by
/// an index that lands inside it (an index past the slice reads no node; a slice at the end of the
/// path is a new sequence, not a node), a bound is not an integer, or the slice is not of a sequence.
///
/// `None` too for a slice of an alias, which `tree` marks: yq slices the alias node's own content,
/// which is empty, so the read names no node, where `root` has the alias expanded into its anchor's
/// sequence and would name one of the anchor's elements.
fn path_through_slices(
    path: &OwnedValue,
    root: &OwnedValue,
    tree: &CommentTree,
) -> Option<OwnedValue> {
    let OwnedValue::Array(steps) = path else {
        return None; // patchcov: coverage tolerate-line reason="unreachable: `path` is the raw output of `path(..)`, always an array (see `meta_path_from_value`)"
    };
    if !steps
        .iter()
        .any(|step| matches!(step, OwnedValue::Object(_)))
    {
        return None;
    }
    let int = |v: &OwnedValue| match v {
        OwnedValue::Int(i) | OwnedValue::NumberLiteral(NumberRepr::Int(i), _) => Some(*i),
        _ => None,
    };
    let mut out: Vec<OwnedValue> = Vec::with_capacity(steps.len());
    let mut window: Option<std::ops::Range<usize>> = None;
    for step in steps {
        if let OwnedValue::Object(bounds) = step {
            let within = match window.take() {
                Some(window) => window,
                None => {
                    let at = meta_path_from_value(
                        &OwnedValue::Array(out.iter().cloned().collect()),
                        root,
                    )?;
                    let OwnedValue::Array(items) = owned_value_at(root, &at)? else {
                        return None;
                    };
                    let steps: Vec<TreeStep<'_>> = at
                        .iter()
                        .map(|step| match step {
                            MetaPathStep::Key(key) => TreeStep::Key(key.as_str()),
                            MetaPathStep::Index(i) => TreeStep::Index(*i),
                        })
                        .collect();
                    if comment_tree_at_path(tree, &steps)
                        .is_none_or(|node| node.alias_name().is_some())
                    {
                        return None;
                    }
                    0..items.len()
                }
            };
            let bound = |name: &str| match bounds.get(name) {
                Some(
                    OwnedValue::Null
                    | OwnedValue::SpelledScalar(succinctly::jq::ScalarKind::Null, _),
                ) => Some(None),
                Some(v) => int(v).map(Some),
                None => None,
            };
            let range = jq::literal_slice_range(bound("start")?, bound("end")?, within.len());
            window = Some(within.start + range.start..within.start + range.end);
            continue;
        }
        match window.take() {
            None => out.push(step.clone()),
            Some(window) => {
                let k = int(step)?;
                let position = if k >= 0 {
                    usize::try_from(k).ok().filter(|&k| k < window.len())?
                } else {
                    window
                        .len()
                        .checked_sub(usize::try_from(k.unsigned_abs()).ok()?)?
                };
                out.push(OwnedValue::Int(
                    i64::try_from(window.start + position).ok()?,
                ));
            }
        }
    }
    window
        .is_none()
        .then(|| OwnedValue::Array(out.into_iter().collect()))
}

/// The static path to the one node `value_expr` evaluates to over `root`, or `None`. `tree`, when
/// given, is `root`'s comment tree for slice folding (still marking aliases `root` has expanded).
fn static_read_path_of(
    value_expr: &Expr,
    root: &OwnedValue,
    tree: Option<&CommentTree>,
) -> Option<Vec<MetaPathStep>> {
    let asked = Expr::Builtin(Builtin::Path(Box::new(value_expr.clone())));
    let paths = evaluate_input_quiet(root, &asked)?;
    let [path] = paths.as_slice() else {
        return None;
    };
    let folded = tree.and_then(|tree| path_through_slices(path, root, tree));
    let steps = meta_path_from_value(folded.as_ref().unwrap_or(path), root)?;
    if steps.is_empty() {
        return None;
    }
    // The operand must give that node's own value, not a value computed beside it.
    let node = owned_value_at(root, &steps)?;
    let values = evaluate_input_quiet(root, value_expr)?;
    if values.as_slice() != std::slice::from_ref(node) {
        return None;
    }
    Some(steps)
}

/// The static navigation to the one node `value_expr` evaluates to over `root`, or `None`. `tree` is
/// `root`'s comment tree, which still marks the aliases `root` has expanded.
fn static_read_of(value_expr: &Expr, root: &OwnedValue, tree: &CommentTree) -> Option<Expr> {
    let steps = static_read_path_of(value_expr, root, Some(tree))?;
    nav_expr_of(&steps)
}

/// One stage of a chain read by [`propagate_assign_copied_presentation`] and
/// [`propagate_assign_spellings`] (#5249).
enum CopyStage<'e> {
    Assign(&'e Expr, &'e Expr),
    /// `+=` or `-=` — behaves as a copy only when the target was absent or `null` at this stage.
    AddSub(&'e AssignOp, &'e Expr, &'e Expr),
    /// `PATH |= FILTER` — never copies a source, but writes `PATH` while leaving other copies
    /// intact (#9215).
    Update(&'e Expr, &'e Expr),
    /// A static mapping-key deletion (`del(.d)`), which leaves every array index unchanged.
    Del(Vec<PathStep>),
}

/// Extract a root-level chain of `=`, `+=`/`-=`, `|=`, identity, and static mapping-key `del`
/// stages (#5249, #9215). `None` if any stage is outside that set.
fn collect_copy_chain(expr: &Expr) -> Option<Vec<CopyStage<'_>>> {
    match expr {
        Expr::Assign { path, value } => {
            Some(vec![CopyStage::Assign(path.as_ref(), value.as_ref())])
        }
        Expr::CompoundAssign {
            op: op @ (AssignOp::Add | AssignOp::Sub),
            path,
            value,
        } => Some(vec![CopyStage::AddSub(op, path.as_ref(), value.as_ref())]),
        Expr::Update { path, filter } => {
            Some(vec![CopyStage::Update(path.as_ref(), filter.as_ref())])
        }
        Expr::Builtin(Builtin::Del(inner)) => {
            fn key_dels(expr: &Expr, out: &mut Vec<CopyStage<'_>>) -> bool {
                match expr {
                    Expr::Paren(e) | Expr::Optional(e) => key_dels(e, out),
                    Expr::Comma(bs) => !bs.is_empty() && bs.iter().all(|b| key_dels(b, out)),
                    _ => {
                        let mut steps = Vec::new();
                        let ok = static_path_steps(expr, &mut steps)
                            && matches!(steps.last(), Some(PathStep::Key(_)));
                        if ok {
                            out.push(CopyStage::Del(steps));
                        }
                        ok
                    }
                }
            }
            let mut out = Vec::new();
            key_dels(inner, &mut out).then_some(out)
        }
        Expr::Identity => Some(Vec::new()),
        Expr::Paren(inner) | Expr::Optional(inner) => collect_copy_chain(inner),
        Expr::Pipe(_) => {
            let mut stages = Vec::new();
            flatten_plain_pipe(expr, &mut stages);
            let mut out = Vec::new();
            let mut trailing_meta = false;
            for stage in stages {
                if matches!(
                    strip_parens(stage),
                    Expr::MetaAssign {
                        slot: MetaSlot::Style
                            | MetaSlot::LineComment
                            | MetaSlot::HeadComment
                            | MetaSlot::FootComment
                            | MetaSlot::Comments,
                        ..
                    }
                ) {
                    trailing_meta = true;
                    continue;
                }
                if trailing_meta && !matches!(strip_parens(stage), Expr::Identity) {
                    return None;
                }
                out.extend(collect_copy_chain(stage)?);
            }
            Some(out)
        }
        _ => None,
    }
}

/// Copy the source node's trailing comment and flow style through a plain assignment (or `+=`/`-=`
/// into an absent or `null` target) whose value is a static read of it (#5249, the comment and
/// flow-style rows of #2505): `.c = .b` on `b: [*x] # t` writes `c: [*x] # t`, because go-yaml's
/// `Set` copies the whole source node, so the comments and flow style under it ride along with the
/// value.
///
/// What yq copies is decided per slot, each captured against the pinned binary:
///
/// - **The trailing comment** is the source's whenever the source has one (`.c = .b` over
///   `c: 3 # cc` is `c: 2 # bc`) and the target's own otherwise (`b: 2` over `c: 3 # cc` is
///   `c: 2 # cc`).
/// - **Everything under the node** (an item's or a field's comment and style, a key's comment)
///   is the source's, because the target takes the source's content wholesale.
/// - **The node's own style** is flow when either node is flow, and otherwise the source's
///   unless the target already is a non-empty container of the same kind, which keeps the style
///   it had. So `b: [1]` over a block `c: [9]` is `c: [1]`, a block `b` over a non-empty flow
///   `c` stays flow, and a block `b` over an empty or scalar `c` is block.
///
/// A scalar's quoting and an explicit tag, and a container's tag, are copied by
/// [`copied_scalar_presentation`] and [`copied_container_tag`] (#5257).
///
/// A sequence item and a mapping value both take the head and foot lines of the value they copy
/// ([`copy_source`], #9041, #9045): on a sequence item into `head_comment`/`foot_comment`, and on
/// a mapping value into `value_head`/`value_foot` so the target key's own comments stay untouched.
/// Never copied: an anchor declaration, which the target never takes
/// ([`propagate_assign_alias_marks`] owns every alias mark, so the copy carries none).
///
/// The copy is made only when the finished value at the target equals the value at the source:
/// a source a later stage rewrites (`.c = .b | .b = 5`) has presentation that no longer
/// describes the target, and a shape-parallel clone of it would not line up with the value. The
/// same holds for a target a later stage edits (`.c = .b | .c[0].a = 2`), where yq still carries
/// the comment and style and this prints plain.
fn propagate_assign_copied_presentation(
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) -> bool {
    propagate_arithmetic_write(expr, value, pristine_value, pristine, tree);
    if has_merge_write(expr) {
        propagate_merge_write_keys(expr, value, pristine_value, pristine, tree);
    }
    // Every step below reads from and writes to the document root, as in
    // [`propagate_assign_spellings`].
    let Some(stages) = collect_copy_chain(expr) else {
        return false;
    };
    let mut copied_any = false;
    let stage_count = stages.len();
    let lone = stage_count == 1;
    let has_merge_stage = stages.iter().any(|s| match s {
        CopyStage::Assign(_, value_expr) => {
            is_assign_merge_rhs(value_expr)
                || reshape_presentation::assign_entries_rhs_supported(value_expr)
        }
        CopyStage::AddSub(AssignOp::Add, _, value_expr) => is_assign_merge_rhs(value_expr),
        _ => false,
    });
    let track_values = !lone
        && (has_merge_stage
            || stages
                .iter()
                .any(|s| matches!(s, CopyStage::AddSub(..) | CopyStage::Del(_))));
    let mut cur_value: Option<OwnedValue> = track_values.then(|| pristine_value.clone());
    let mut cur_tree: Option<CommentTree> = (!lone && has_merge_stage).then(|| pristine.clone());
    for (stage, item) in stages.iter().enumerate() {
        let (compound_op, path_expr, value_expr) = match item {
            CopyStage::Assign(path_expr, value_expr) => (None, *path_expr, *value_expr),
            CopyStage::AddSub(op, path_expr, value_expr) => (Some(*op), *path_expr, *value_expr),
            CopyStage::Update(_, filter_expr) => {
                if !matches!(strip_parens(filter_expr), Expr::Identity) {
                    cur_value = None;
                    cur_tree = None;
                }
                continue;
            }
            CopyStage::Del(path) => {
                let prev_val = cur_tree.is_some().then(|| cur_value.clone()).flatten();
                if cur_value
                    .as_mut()
                    .is_some_and(|v| del_owned_at(v, path).is_none())
                {
                    cur_value = None;
                    cur_tree = None;
                } else if let (Some(prev_val), Some(next_val), Some(prev_tree)) =
                    (prev_val, cur_value.as_ref(), cur_tree.take())
                {
                    let del_target = WriteTarget {
                        path: path.clone(),
                        kind: WriteKind::Del,
                        fresh: false,
                        copies: false,
                        stage: 0,
                        array_shape: ArrayWriteShape::None,
                        literal_keys: None,
                        spelled_keys: Vec::new(),
                    };
                    cur_tree = Some(reconcile_presentation(
                        &prev_val,
                        &prev_tree,
                        next_val,
                        &[del_target],
                    ));
                }
                continue;
            }
        };
        let stage_val: Option<&OwnedValue> = if track_values {
            cur_value.as_ref()
        } else if stage == 0 {
            Some(pristine_value)
        } else {
            None
        };
        // A negative index (`.a[-1] = .a[0]`) names the node counted from the end of the array
        // as the write found it; `stage_val` holds that value at stage 0 and across tracked chains.
        let resolved_path = stage_val.and_then(|v| resolve_static_steps(path_expr, v, true));
        let resolved_value = stage_val.and_then(|v| resolve_static_steps(value_expr, v, true));
        let path_expr = resolved_path.as_ref().unwrap_or(path_expr);
        let value_expr = resolved_value.as_ref().unwrap_or(value_expr);
        let Some(raw_targets) = static_nav_targets(path_expr, true).or_else(|| {
            (matches!(strip_parens(path_expr), Expr::Identity)
                && compound_op.is_none()
                && copied_reads(value_expr, lone, &[Vec::new()]).is_some())
            .then(|| vec![Vec::new()])
        }) else {
            if track_values {
                cur_value = None;
                cur_tree = None;
            }
            continue;
        };
        let reads = match compound_op {
            None => copied_reads(value_expr, lone, &raw_targets),
            Some(_) => static_nav_steps(value_expr).map(|steps| vec![steps]),
        };
        let mut stage_traced: Option<OwnedValue> = None;
        if let Some(reads) = reads {
            // Each read in turn, skipping one the document lacks, as yq writes each result of the
            // right side over the last (`.c = (.a, .nope)` is `.a`'s node).
            // Read before any target is written, as `(.c, .d) = .c` must copy what `.c` held going
            // in. At stage 0 of a multi-stage chain, if the finished source no longer matches any
            // target (e.g. a later stage rewrote or deleted it: `.c += .b | .b = 9`), fall back to
            // the pristine node it read.
            let mut sources: Option<Vec<(CommentTree, &OwnedValue)>> = reads
                .iter()
                .filter_map(|steps| {
                    let read = owned_value_at(value, &meta_path_of(steps))?;
                    Some(
                        comment_tree_at_path_mut(tree, steps)
                            .map(|node| (copy_source(node, steps), read)),
                    )
                })
                .collect();
            let has_matching_target = |srcs: &[(CommentTree, &OwnedValue)]| {
                srcs.last().is_some_and(|(_, read)| {
                    raw_targets
                        .iter()
                        .any(|steps| owned_value_at(value, &meta_path_of(steps)) == Some(*read))
                })
            };
            if stage == 0
                && (!lone || raw_targets.iter().any(Vec::is_empty))
                && !sources.as_deref().is_some_and(has_matching_target)
            {
                sources = reads
                    .iter()
                    .filter_map(|steps| {
                        let read = owned_value_at(pristine_value, &meta_path_of(steps))?;
                        Some(
                            comment_tree_at_path(pristine, steps)
                                .map(|node| (copy_source(node, steps), read)),
                        )
                    })
                    .collect();
            }
            if let Some(sources) = sources {
                if let Some(&(_, read)) = sources.last() {
                    // Only the targets that still hold what was read take a copy, so a stage that
                    // copies nothing clones nothing. For `+=`/`-=`, only targets that were absent
                    // or `null` before this stage ran copy the source.
                    // A node copied onto itself (`.d = .d`) is left as it was, the anchors below
                    // it included, which a copy of it would not carry (#8612).
                    let onto_itself = |steps: &[TreeStep<'_>]| matches!(&reads[..], [only] if meta_path_of(only) == meta_path_of(steps));
                    let later_replaces = |steps: &[TreeStep<'_>]| {
                        let target = meta_path_of(steps);
                        stages[stage + 1..].iter().any(|later| {
                            let CopyStage::Update(upd_path, upd_filter) = later else {
                                return false;
                            };
                            if matches!(strip_parens(upd_filter), Expr::Identity) {
                                return false;
                            }
                            write_regions(upd_path, None).is_none_or(|regions| {
                                regions.iter().any(|(prefix, _)| {
                                    let prefix = meta_path_of(prefix);
                                    prefix.len() <= target.len()
                                        && same_node_or_under(&prefix, &target)
                                })
                            })
                        })
                    };
                    let targets: Vec<_> = raw_targets
                        .iter()
                        .filter(|steps| !onto_itself(steps) && !later_replaces(steps))
                        .filter(|steps| {
                            if compound_op.is_some() {
                                stage_val.is_some_and(|v| {
                                    owned_value_at(v, &meta_path_of(steps))
                                        .is_none_or(OwnedValue::is_null)
                                })
                            } else {
                                true
                            }
                        })
                        .filter(|steps| owned_value_at(value, &meta_path_of(steps)) == Some(read))
                        .collect();
                    for path_steps in targets {
                        if let Some(target) = comment_tree_at_path_or_create_mut(tree, path_steps) {
                            // What the target was before the write decides it, not the tree, which
                            // the write has already grown to the new value's shape. If an earlier
                            // stage nulled a target before `+=`/`-=`, treat it as a fresh null
                            // rather than its pristine non-null node.
                            let pristine_old = comment_tree_at_path(pristine, path_steps)
                                .zip(owned_value_at(pristine_value, &meta_path_of(path_steps)));
                            let old = if stage > 0 && compound_op.is_some() {
                                let cur_held = stage_val
                                    .and_then(|v| owned_value_at(v, &meta_path_of(path_steps)));
                                pristine_old.filter(|(_, pv)| Some(*pv) == cur_held)
                            } else {
                                pristine_old
                            };
                            let mut copied: Option<(CommentTree, &OwnedValue)> = None;
                            for (source, read) in &sources {
                                let (meta, old) = match &copied {
                                    None => (target.meta().clone(), old),
                                    Some((node, held)) => {
                                        (node.meta().clone(), Some((node, *held)))
                                    }
                                };
                                copied = Some((copied_node(meta, source, read, old), *read));
                            }
                            if let Some((mut copy, _)) = copied {
                                // A copied node takes the source value's own head and foot
                                // comments, each only where the copy has one (#9041, #9045). On a
                                // sequence item they live in `head_comment`/`foot_comment`; on a
                                // mapping value `head_comment`/`foot_comment` belong to its key
                                // (which stay) and the value's own live in `value_head`/`value_foot`.
                                let last = |lines: fn(&NodeMeta) -> &[String]| {
                                    sources
                                        .iter()
                                        .rev()
                                        .map(|(source, _)| lines(source.meta()))
                                        .find(|lines| !lines.is_empty())
                                };
                                if matches!(path_steps.last(), Some(TreeStep::Index(_))) {
                                    let head = last(NodeMeta::head_comment)
                                        .unwrap_or_else(|| copy.meta().head_comment())
                                        .to_vec();
                                    let foot = last(NodeMeta::foot_comment)
                                        .unwrap_or_else(|| copy.meta().foot_comment())
                                        .to_vec();
                                    *copy.meta_mut() = copy.meta().with_head_foot(head, foot);
                                } else {
                                    let head = last(NodeMeta::head_comment);
                                    let foot = last(NodeMeta::foot_comment);
                                    if head.is_some() || foot.is_some() {
                                        let mut meta = copy.meta().clone();
                                        if let Some(head) = head {
                                            meta = meta.with_value_head(head.to_vec());
                                        }
                                        if let Some(foot) = foot {
                                            meta = meta.with_value_foot(foot.to_vec());
                                        }
                                        *copy.meta_mut() = meta;
                                    }
                                }
                                *target = copy;
                                copied_any = true;
                            }
                        } // patchcov: coverage tolerate-line reason="unreachable: the value at the target exists (checked above), and the tree stops short of it only at a leaf, which the lookup grows (#5249)"
                    }
                }
            }
        } else if compound_op.is_none_or(|op| matches!(op, AssignOp::Add))
            && is_assign_merge_rhs(value_expr)
        {
            // #7070: a plain assignment (or `+=` into an absent/null target) whose right side is a
            // `+` / `*` merge (`.c = .a + null`, `.c = (.a + "z")`, `.c = .m + .absent`,
            // `.c = .a * null`): trace the right side's presentation against the pre-stage document
            // and copy it onto each target that still holds the traced container value. Skip a
            // non-empty target that is also read as an operand of the `+` / `*` chain
            // (`.a = .a + "z"`, `.a = null + .a`, `.a = (.a + "z") + "w"`), so `copied_node` does
            // not strip anchors declared on its existing elements.
            let mut read_paths = Vec::new();
            collect_arith_read_paths(value_expr, stage_val, &mut read_paths);
            let eligible: Vec<_> = raw_targets
                .iter()
                .filter(|steps| {
                    if compound_op.is_some() {
                        return stage_val.is_some_and(|v| {
                            owned_value_at(v, &meta_path_of(steps)).is_none_or(OwnedValue::is_null)
                        });
                    }
                    let target_path = meta_path_of(steps);
                    if !read_paths.iter().any(|p| p == &target_path) {
                        return true;
                    }
                    // An empty container target (`a: []` with `.a = .b + .a` or `.a = .a * .b`)
                    // has no element anchors to lose, and `copied_node` keeps any anchor on the
                    // container itself.
                    match stage_val.and_then(|v| owned_value_at(v, &target_path)) {
                        Some(OwnedValue::Array(items)) => items.is_empty(),
                        Some(OwnedValue::Object(fields)) => fields.is_empty(),
                        // A scalar has no elements, and its own anchor stays (#9037).
                        Some(_) => !lone,
                        None => false,
                    }
                })
                .collect();
            let need_advance = cur_tree.is_some() && stage + 1 < stage_count;
            if !eligible.is_empty() || need_advance {
                let traced = if stage == 0 {
                    reshape_presentation::trace(
                        value_expr,
                        &(pristine_value.clone(), pristine.clone()),
                    )
                } else if let (Some(cv), Some(ct)) = (cur_value.as_ref(), cur_tree.as_ref()) {
                    reshape_presentation::trace(value_expr, &(cv.clone(), ct.clone()))
                } else {
                    None
                };
                if let Some((traced_val, traced_tree)) = traced {
                    if need_advance {
                        stage_traced = Some(traced_val.clone());
                    }
                    // A lone scalar write is `propagate_arithmetic_write`'s; in a chain it is
                    // copied here, against the document the stage found (#9037).
                    if !lone || matches!(traced_val, OwnedValue::Array(_) | OwnedValue::Object(_)) {
                        for path_steps in eligible {
                            if owned_value_at(value, &meta_path_of(path_steps)) != Some(&traced_val)
                            {
                                continue;
                            }
                            if let Some(target) =
                                comment_tree_at_path_or_create_mut(tree, path_steps)
                            {
                                let pristine_old = comment_tree_at_path(pristine, path_steps)
                                    .zip(owned_value_at(pristine_value, &meta_path_of(path_steps)));
                                let old = if stage > 0 && compound_op.is_some() {
                                    let cur_held = stage_val
                                        .and_then(|v| owned_value_at(v, &meta_path_of(path_steps)));
                                    pristine_old.filter(|(_, pv)| Some(*pv) == cur_held)
                                } else {
                                    pristine_old
                                };
                                *target = copied_node(
                                    target.meta().clone(),
                                    &traced_tree,
                                    &traced_val,
                                    old,
                                );
                            } // patchcov: coverage tolerate-line reason="unreachable: the value at the target exists (checked above), and the tree stops short of it only at a leaf, which the lookup grows (#5249)"
                        }
                    }
                }
            }
        } else if compound_op.is_none()
            && reshape_presentation::assign_entries_rhs_supported(value_expr)
        {
            let base = if stage == 0 {
                Some((pristine_value, pristine))
            } else {
                cur_value.as_ref().zip(cur_tree.as_ref())
            };
            if let Some(base) = base {
                stage_traced = propagate_assign_entries_rhs(
                    value_expr,
                    &raw_targets,
                    value,
                    pristine_value,
                    pristine,
                    base,
                    tree,
                );
            }
        }
        if stage + 1 < stage_count {
            advance_stage_state(
                (compound_op, path_expr, value_expr),
                &raw_targets,
                stage_traced.as_ref(),
                &mut cur_value,
                &mut cur_tree,
            );
        }
    }
    copied_any
}

/// Replay an assignment whose right side builds an entry or key list (`.r = (to_entries |
/// reverse)`, `.r = [to_entries]`, `.r = {"k": to_entries}`, #9258): yq vivifies an absent
/// target path as `null` before evaluating the right side.
#[cold]
#[inline(never)]
fn propagate_assign_entries_rhs(
    value_expr: &Expr,
    raw_targets: &[Vec<TreeStep<'_>>],
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    base: (&OwnedValue, &CommentTree),
    tree: &mut CommentTree,
) -> Option<OwnedValue> {
    let mut last_traced = None;
    for path_steps in raw_targets {
        let target_path = meta_path_of(path_steps);
        let Some(target_val) = owned_value_at(value, &target_path) else {
            continue;
        };
        let mut viv_val = base.0.clone();
        if owned_value_at(&viv_val, &target_path).is_none()
            && set_owned_at(
                &mut viv_val,
                &tree_steps_to_path_steps(path_steps),
                OwnedValue::Null,
            )
            .is_none()
        {
            continue; // patchcov: coverage tolerate-line reason="unreachable: `value` already holds a value at `target_path`, so vivifying it on `base` cannot fail through a scalar (#9258)"
        }
        let Some((_, traced_tree)) =
            reshape_presentation::trace(value_expr, &(viv_val, base.1.clone()))
                .filter(|(tv, _)| target_val == tv)
        else {
            continue;
        };
        if let Some(target) = comment_tree_at_path_or_create_mut(tree, path_steps) {
            let old = comment_tree_at_path(pristine, path_steps)
                .zip(owned_value_at(pristine_value, &target_path));
            *target = copied_node(target.meta().clone(), &traced_tree, target_val, old);
        } // patchcov: coverage tolerate-line reason="unreachable: the value at the target exists (checked above), and the tree stops short of it only at a leaf, which the lookup grows (#9258)"
        last_traced = Some(target_val.clone());
    }
    last_traced
}

fn is_mul_expr(expr: &Expr) -> bool {
    matches!(expr, Expr::Arithmetic { op, .. } if matches!(op, ArithOp::Mul(_)))
}

/// Zero-allocation check for `*` merge writes so non-merge writes skip [`propagate_merge_write_keys`] (#9299).
fn has_merge_write(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Pipe(stages) => stages.iter().any(has_merge_write),
        Expr::CompoundAssign { op, .. } => matches!(op, AssignOp::Mul(_)),
        Expr::Assign { value, .. } => jq::walk::any_subexpr(value, &mut is_mul_expr),
        Expr::Update { filter, .. } => {
            let f = strip_parens(filter);
            is_mul_expr(f)
                || matches!(f, Expr::CompoundAssign { op, .. } if matches!(op, AssignOp::Mul(_)))
        }
        _ => false,
    }
}

/// Static target paths of a non-deleting write stage, or `None` for `del` / unsupported stages.
fn static_stage_targets(stage: &Expr, doc: &OwnedValue) -> Option<Vec<Vec<MetaPathStep>>> {
    if jq::walk::any_subexpr(stage, &mut |e| {
        matches!(e, Expr::Builtin(Builtin::Del(_) | Builtin::DelPaths(_)))
    }) {
        return None;
    }
    let path = match strip_parens(stage) {
        Expr::Assign { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::Update { path, .. } => path.as_ref(),
        _ => return None,
    };
    let resolved = resolve_static_steps(path, doc, true);
    let path = resolved.as_ref().unwrap_or(path);
    if matches!(strip_parens(path), Expr::Identity) {
        Some(vec![Vec::new()])
    } else {
        let targets = static_nav_targets_in(path, true, Some(doc))?;
        Some(targets.into_iter().map(|s| meta_path_of(&s)).collect())
    }
}

/// Whether `expr` may read any path written by `earlier` (conservative `true` for non-static reads).
fn rhs_may_read_written(expr: &Expr, doc: &OwnedValue, earlier: &[Vec<Vec<MetaPathStep>>]) -> bool {
    if is_closed_literal(expr) {
        return false;
    }
    let resolved = resolve_static_steps(expr, doc, true);
    let expr = resolved.as_ref().unwrap_or(expr);
    if let Some(steps) = static_nav_steps_in(expr, Some(doc)) {
        let p = meta_path_of(&steps);
        return earlier.iter().flatten().any(|t| meta_paths_overlap(&p, t));
    }
    match strip_parens(expr) {
        Expr::Arithmetic { left, right, .. } => {
            rhs_may_read_written(left, doc, earlier) || rhs_may_read_written(right, doc, earlier)
        }
        _ => true,
    }
}

fn tree_has_key_meta(tree: &CommentTree) -> bool {
    match tree {
        CommentTree::Object(_, fs, ks) => !ks.is_empty() || fs.values().any(tree_has_key_meta),
        CommentTree::Array(_, items) => items.iter().any(tree_has_key_meta),
        CommentTree::Leaf(_) | CommentTree::Silent(_) => false,
    }
}

/// Overlay mapping-key presentation (`KeyMeta`) from `merged` onto `target` in place, keeping
/// `target`'s own node metadata, value presentation, and anchors intact (#9299).
#[cold]
#[inline(never)]
fn overlay_merged_keys(target: &mut CommentTree, merged: &CommentTree, value: &OwnedValue) {
    let materialize = matches!(target, CommentTree::Leaf(_) | CommentTree::Silent(_));
    if materialize && !tree_has_key_meta(merged) {
        return;
    }
    match (value, merged) {
        (OwnedValue::Object(members), CommentTree::Object(_, m_fields, m_keys)) => {
            if materialize {
                *target = CommentTree::object(target.take_meta(), IndexMap::new(), IndexMap::new());
            }
            if let CommentTree::Object(_, t_fields, t_keys) = target {
                for (k, v) in members {
                    if let Some(meta) = m_keys.get(k) {
                        *t_keys.entry_or_default(k.to_owned()) = meta.clone();
                    } else if let Some(slot) = t_keys.get_mut(k) {
                        *slot = KeyMeta::default();
                    }
                    if let Some(m_child) = m_fields.get(k) {
                        if let Some(t_child) = t_fields.get_mut(k) {
                            overlay_merged_keys(t_child, m_child, v);
                        } else if tree_has_key_meta(m_child) {
                            let mut fresh = CommentTree::empty();
                            overlay_merged_keys(&mut fresh, m_child, v);
                            t_fields.insert(k.to_owned(), fresh);
                        }
                    }
                }
            }
        }
        (OwnedValue::Array(items), CommentTree::Array(_, m_items)) => {
            if materialize {
                *target = CommentTree::array(target.take_meta(), Vec::new());
            }
            if let CommentTree::Array(_, t_items) = target {
                if t_items.len() < items.len() && tree_has_key_meta(merged) {
                    t_items.resize_with(items.len(), CommentTree::empty);
                }
                for ((item, t_c), m_c) in items.iter().zip(t_items.iter_mut()).zip(m_items.iter()) {
                    overlay_merged_keys(t_c, m_c, item);
                }
            }
        }
        _ => {}
    }
}

/// Apply `*` merge-write key presentation onto targets in `tree` (#9299).
#[cold]
#[inline(never)]
fn propagate_merge_write_keys(
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) {
    use reshape_presentation as rp;
    use std::borrow::Cow;
    enum Stage<'a> {
        Assign(&'a Expr),
        Mul(MergeFlags, &'a Expr),
        Update(Cow<'a, Expr>),
    }
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    let Some(all_targets): Option<Vec<_>> = stages
        .iter()
        .map(|s| static_stage_targets(s, pristine_value))
        .collect()
    else {
        return;
    };
    let overlay = |at: &[MetaPathStep], v: &OwnedValue, m: &CommentTree, t: &mut CommentTree| {
        if owned_value_at(value, at) == Some(v) {
            if let Some(dst) = comment_tree_at_path_or_create_mut(t, &meta_path_to_tree_steps(at)) {
                overlay_merged_keys(dst, m, v);
            }
        }
    };
    for (idx, stage) in stages.iter().enumerate() {
        let kind = match strip_parens(stage) {
            Expr::CompoundAssign {
                op: AssignOp::Mul(f),
                value: r,
                ..
            } => Stage::Mul(*f, r),
            Expr::Assign { value: r, .. }
                if jq::walk::any_subexpr(r, &mut is_mul_expr) && rp::assign_rhs_supported(r) =>
            {
                Stage::Assign(r)
            }
            Expr::Update { filter, .. } => {
                let mf =
                    match strip_parens(filter) {
                        f if is_mul_expr(f) => Cow::Borrowed(filter.as_ref()),
                        Expr::CompoundAssign {
                            op: AssignOp::Mul(f),
                            path: p,
                            value: r,
                        } if matches!(strip_parens(p), Expr::Identity) => Cow::Owned(
                            Expr::arithmetic(ArithOp::Mul(*f), Expr::Identity, (**r).clone()),
                        ),
                        _ => continue,
                    };
                if !rp::assign_rhs_supported(&mf) {
                    continue;
                }
                Stage::Update(mf)
            }
            _ => continue,
        };
        let rhs = match &kind {
            Stage::Assign(r) | Stage::Mul(_, r) => Some(*r),
            Stage::Update(_) => None,
        };
        let cur = &all_targets[idx];
        if stages.len() > 1 {
            let prev = &all_targets[..idx];
            let stale =
                idx > 0 && rhs.is_some_and(|r| rhs_may_read_written(r, pristine_value, prev));
            let clash = all_targets.iter().enumerate().any(|(j, o)| {
                j != idx
                    && cur
                        .iter()
                        .any(|a| o.iter().any(|b| meta_paths_overlap(a, b)))
            });
            if stale || clash {
                continue;
            }
        }
        let is_box = |at: &[MetaPathStep]| {
            matches!(
                owned_value_at(value, at),
                Some(OwnedValue::Object(_) | OwnedValue::Array(_))
            )
        };
        if !cur.iter().any(|at| is_box(at)) {
            continue;
        }
        let res = rhs.and_then(|r| resolve_static_steps(r, pristine_value, true));
        let trace_doc = |e: &Expr| rp::trace(e, &(pristine_value.clone(), pristine.clone()));
        match kind {
            Stage::Assign(r) => {
                if let Some((v, m)) = trace_doc(res.as_ref().unwrap_or(r)) {
                    for at in cur.iter().filter(|at| is_box(at)) {
                        overlay(at, &v, &m, tree);
                    }
                }
            }
            Stage::Mul(flags, r) => {
                let r = res.as_ref().unwrap_or(r);
                for at in cur.iter().filter(|at| is_box(at)) {
                    let lhs = at
                        .is_empty()
                        .then_some(Expr::Identity)
                        .or_else(|| nav_expr_of(at));
                    if let Some((v, m)) = lhs
                        .map(|l| Expr::arithmetic(ArithOp::Mul(flags), l, r.clone()))
                        .filter(rp::assign_rhs_supported)
                        .and_then(|e| trace_doc(&e))
                    {
                        overlay(at, &v, &m, tree);
                    }
                }
            }
            Stage::Update(mf) => {
                for at in cur.iter().filter(|at| is_box(at)) {
                    let sub_t = comment_tree_at_path(pristine, &meta_path_to_tree_steps(at))
                        .cloned()
                        .unwrap_or_else(CommentTree::empty);
                    if let Some((v, m)) = owned_value_at(pristine_value, at)
                        .and_then(|sv| rp::trace(&mf, &(sv.clone(), sub_t)))
                    {
                        overlay(at, &v, &m, tree);
                    }
                }
            }
        }
    }
}

/// A write of scalar arithmetic (#9037): `.x = .k + .f`, `.k += .f`, `.k |= . + 1.5`. yq computes it
/// on a copy of the left operand and writes that node as `=` writes a copy, so `!!int 5 # k` plus
/// `1.5` is `!!float 6.5 # k` (`reshape_presentation::scalar_arithmetic_pair`). The write passes
/// left a bare node, or the target's own with the core tag the new value no longer has dropped.
fn propagate_arithmetic_write(
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) {
    let arith_op = |op: &AssignOp| match op {
        AssignOp::Add => Some(ArithOp::Add),
        AssignOp::Sub => Some(ArithOp::Sub),
        AssignOp::Mul(flags) => Some(ArithOp::Mul(*flags)),
        _ => None,
    };
    let (path, arith) = match strip_parens(expr) {
        Expr::Assign { path, value } => (path, std::borrow::Cow::Borrowed(&**value)),
        Expr::CompoundAssign { op, path, value } => {
            let Some(op) = arith_op(op) else { return };
            let arith = Expr::arithmetic(op, (**path).clone(), (**value).clone());
            (path, std::borrow::Cow::Owned(arith))
        }
        // `. OP literal`: what `|=` computes from the target alone.
        Expr::Update { path, filter } => match strip_parens(filter) {
            Expr::Arithmetic {
                op, left, right, ..
            } if matches!(**left, Expr::Identity) && is_closed_literal(right) => {
                let arith = Expr::arithmetic(*op, (**path).clone(), (**right).clone());
                (path, std::borrow::Cow::Owned(arith))
            }
            _ => return,
        },
        _ => return,
    };
    if !matches!(strip_parens(&arith), Expr::Arithmetic { .. }) {
        return;
    }
    let Some((computed, node)) = scalar_arithmetic_node(&arith, pristine_value, pristine) else {
        return;
    };
    for steps in static_nav_targets(path, true).unwrap_or_default() {
        let at = meta_path_of(&steps);
        if owned_value_at(value, &at) != Some(&computed) {
            continue;
        }
        let old = comment_tree_at_path(pristine, &steps).zip(owned_value_at(pristine_value, &at));
        if let Some(target) = comment_tree_at_path_or_create_mut(tree, &steps) {
            *target = copied_node(target.meta().clone(), &node, &computed, old);
        }
    }
}

/// The value and node of scalar arithmetic over static reads and literals of `value` (#9037), read
/// in place rather than from a copy of the document: `None` for any other shape, an absent read or
/// a read whose node `tree` does not hold.
fn scalar_arithmetic_node(
    expr: &Expr,
    value: &OwnedValue,
    tree: &CommentTree,
) -> Option<(OwnedValue, CommentTree)> {
    match strip_parens(expr) {
        Expr::Arithmetic {
            op, left, right, ..
        } => reshape_presentation::scalar_arithmetic_pair(
            op,
            &scalar_arithmetic_node(left, value, tree)?,
            &scalar_arithmetic_node(right, value, tree)?,
        ),
        read => reshape_presentation::closed_literal_pair(read).or_else(|| {
            let steps = static_nav_steps(read)?;
            let node = comment_tree_at_path(tree, &steps)?.clone();
            Some((owned_value_at(value, &meta_path_of(&steps))?.clone(), node))
        }),
    }
}

/// The node a copy reads at `steps` (#9041, #9045). A mapping value's `head_comment` and
/// `foot_comment` are its key's, which a copy does not take; its own comments live in `value_head`
/// (deferred lines, #8783, or an earlier item copy, #9045) and `value_foot` (#9045). Normalising
/// them into `head_comment`/`foot_comment` lets every copy target read the source value's own
/// comments uniformly.
fn copy_source(node: &CommentTree, steps: &[TreeStep<'_>]) -> CommentTree {
    let mut node = node.clone();
    let meta = node.meta();
    if matches!(steps.last(), Some(TreeStep::Index(_)))
        || meta.head_comment().is_empty()
            && meta.foot_comment().is_empty()
            && meta.value_head().is_empty()
            && meta.value_foot().is_empty()
    {
        return node;
    }
    let value_head = meta.value_head().to_vec();
    let value_foot = meta.value_foot().to_vec();
    *node.meta_mut() = meta.with_head_foot(value_head, value_foot);
    node
}

/// Advance the tracked pre-stage `(cur_value, cur_tree)` past one stage of a copy chain (#7070),
/// so a later merge-RHS stage (`.b = 1 | .c = .a + "z" | .a = [1]`) traces the document as that
/// stage actually saw it rather than the final mutated result.
fn advance_stage_state(
    (compound_op, path_expr, value_expr): (Option<&AssignOp>, &Expr, &Expr),
    raw_targets: &[Vec<TreeStep<'_>>],
    traced_rhs: Option<&OwnedValue>,
    cur_value: &mut Option<OwnedValue>,
    cur_tree: &mut Option<CommentTree>,
) {
    if cur_value.is_none() {
        *cur_tree = None;
        return;
    }
    let path_targets: Vec<Vec<PathStep>> = raw_targets
        .iter()
        .map(|steps| tree_steps_to_path_steps(steps))
        .collect();
    let prev_val = cur_tree.is_some().then(|| cur_value.clone()).flatten();
    let advanced = cur_value
        .as_mut()
        .is_some_and(|cur| match (compound_op, traced_rhs) {
            (None, Some(rhs)) => path_targets
                .iter()
                .all(|target| set_owned_at(cur, target, rhs.clone()).is_some()),
            (Some(op), Some(rhs)) => {
                let updates: Option<Vec<OwnedValue>> = path_targets
                    .iter()
                    .map(|target| apply_compound_op_owned(op, read_owned_at(cur, target), rhs))
                    .collect();
                updates.is_some_and(|updates| {
                    path_targets
                        .iter()
                        .zip(updates)
                        .all(|(target, next_val)| set_owned_at(cur, target, next_val).is_some())
                })
            }
            (None, None) => advance_owned_assign(cur, &path_targets, value_expr),
            (Some(op), None) => advance_owned_compound(cur, op, &path_targets, value_expr),
        });
    if !advanced {
        *cur_value = None;
        *cur_tree = None;
        return;
    }
    if let (Some(prev_val), Some(next_val), Some(prev_tree)) =
        (prev_val, cur_value.as_ref(), cur_tree.take())
    {
        let stage_expr = match compound_op {
            None => Expr::Assign {
                path: Box::new(path_expr.clone()),
                value: Box::new(value_expr.clone()),
            },
            Some(op) => Expr::CompoundAssign {
                op: *op,
                path: Box::new(path_expr.clone()),
                value: Box::new(value_expr.clone()),
            },
        };
        if let Some(stage_targets) = collect_write_targets(&stage_expr, Some(&prev_val)) {
            let mut next_tree =
                reconcile_presentation(&prev_val, &prev_tree, next_val, &stage_targets);
            propagate_assign_copied_presentation(
                &stage_expr,
                next_val,
                &prev_val,
                &prev_tree,
                &mut next_tree,
            );
            *cur_tree = Some(next_tree);
        }
    }
}

/// Whether `expr` is a `+` or `*` expression whose presentation [`reshape_presentation::trace`]
/// can replay as the right side of an assignment (`.c = .a + null`, `.c = (.a + "z")`, #7070).
fn is_assign_merge_rhs(expr: &Expr) -> bool {
    matches!(
        strip_parens(expr),
        Expr::Arithmetic {
            op: ArithOp::Add | ArithOp::Mul(_),
            ..
        }
    ) && reshape_presentation::assign_rhs_supported(expr)
}

/// Collect every static navigation path read as an operand of a `+` / `*` chain (#7070).
fn collect_arith_read_paths(
    expr: &Expr,
    stage_val: Option<&OwnedValue>,
    out: &mut Vec<Vec<MetaPathStep>>,
) {
    match strip_parens(expr) {
        Expr::Arithmetic {
            op: ArithOp::Add | ArithOp::Mul(_),
            left,
            right,
            ..
        } => {
            collect_arith_read_paths(left, stage_val, out);
            collect_arith_read_paths(right, stage_val, out);
        }
        leaf => {
            let resolved = stage_val.and_then(|v| resolve_static_steps(leaf, v, true));
            if let Some(steps) = static_nav_steps(resolved.as_ref().unwrap_or(leaf)) {
                out.push(meta_path_of(&steps));
            }
        }
    }
}

/// Whether the paths `a` and `b` name the same node of `root`.
fn same_static_node(a: &Expr, b: &Expr, root: &OwnedValue) -> bool {
    let a_resolved = resolve_static_steps(a, root, true);
    let b_resolved = resolve_static_steps(b, root, true);
    match (
        static_nav_steps(a_resolved.as_ref().unwrap_or(a)),
        static_nav_steps(b_resolved.as_ref().unwrap_or(b)),
    ) {
        (Some(a), Some(b)) => meta_path_of(&a) == meta_path_of(&b),
        _ => false,
    }
}

/// Take from the copied node `node` what an appended `value` cannot be written with: a quote or
/// block style that would not read back as the same string, which yq's own copy can produce, and an
/// anchor on a key, which would be declared twice.
fn fit_copy_to_value(node: &mut CommentTree, value: &OwnedValue) {
    match value {
        OwnedValue::String(text) => {
            let breaks = text.contains(['\r', '\u{85}', '\u{2028}', '\u{2029}']);
            let unfit = match node.meta().style {
                "single" | "folded" => breaks || text.contains('\n'),
                "literal" => breaks,
                _ => false,
            };
            if unfit {
                node.meta_mut().style = "";
            }
        }
        OwnedValue::Array(items) => {
            if let CommentTree::Array(_, nodes) = node {
                for (node, item) in nodes.iter_mut().zip(items.iter()) {
                    fit_copy_to_value(node, item);
                }
            }
        }
        OwnedValue::Object(members) => {
            for (key, member) in members {
                node.clear_key_anchor(key);
                if let CommentTree::Object(_, fields, _) = node {
                    if let Some(node) = fields.get_mut(key) {
                        fit_copy_to_value(node, member);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Gives the elements a write appends from document nodes those nodes' presentation (#8711):
/// `.a += .c`, `.a += [.b, .c]` and their `.a = .a + ...` forms. yq appends a clone of each node, so
/// quoting and comments come with it. A node appended by itself, not as an item of a sequence, takes
/// the style of the target's first item -- a string its quoting, a mapping flow or block -- (#7070);
/// a number or boolean keeps its own, where yq would quote it into a string.
///
/// #8793: so are the items of a sequence an assignment builds (`.x = [.b, .b]`), from its first
/// slot, and each stage's of a pipe of appends (`.a += .c | .a += .b`). The stages may share a
/// target, but no target may lie inside another and no stage may read a node a stage writes, so
/// every read is the node as the document had it.
fn propagate_appended_copy_presentation(
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) -> bool {
    let mut applied = false;
    propagate_appended_copy_presentation_inner(
        expr,
        value,
        pristine_value,
        pristine,
        tree,
        &mut applied,
    );
    applied
}

fn propagate_appended_copy_presentation_inner(
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
    applied: &mut bool,
) {
    let stages: Vec<&Expr> = match strip_parens(expr) {
        Expr::Pipe(parts) => parts.iter().map(strip_parens).collect(),
        lone => vec![lone],
    };
    let lone = stages.len() == 1;
    // Each stage's target, right side, and whether it writes the sequence from its first slot.
    let mut writes = Vec::with_capacity(stages.len());
    for stage in stages {
        let write = match stage {
            Expr::CompoundAssign {
                path,
                op: AssignOp::Add,
                value: right,
            } => (path.as_ref(), right.as_ref(), false),
            Expr::Assign { path, value: sum } => match strip_parens(sum) {
                Expr::Arithmetic {
                    op: ArithOp::Add,
                    left,
                    right,
                    ..
                } if same_static_node(path, left, pristine_value) => {
                    (path.as_ref(), right.as_ref(), false)
                }
                built @ Expr::Array(_) => (path.as_ref(), built, true),
                _ => return,
            },
            _ => return,
        };
        writes.push(write);
    }
    // A negative index or a spelled key names a node of the document as each stage finds it,
    // which only the first stage sees as it was.
    let resolved: Vec<_> = writes
        .iter()
        .map(|&(path, right, _)| {
            (
                resolve_static_steps(path, pristine_value, true),
                resolve_static_steps(right, pristine_value, true),
            )
        })
        .collect();
    if !lone && resolved.iter().any(|(p, r)| p.is_some() || r.is_some()) {
        return;
    }
    // The head and foot comments of a mapping's value are its key's, which yq does not clone.
    let node_at = |read: &[TreeStep<'_>]| {
        let value = owned_value_at(pristine_value, &meta_path_of(read))?;
        let mut node = comment_tree_at_path(pristine, read)?.clone();
        if matches!(read.last(), Some(TreeStep::Key(_))) {
            *node.meta_mut() = node.meta().with_head_foot(Vec::new(), Vec::new());
        }
        Some((value, node))
    };
    // Each stage's target, the reads it copies, each appended element's value and node, whether
    // it was appended by itself, and whether it writes from the first slot.
    let mut plans = Vec::with_capacity(writes.len());
    for (&(path_expr, right, from_start), (resolved_path, resolved_right)) in
        writes.iter().zip(&resolved)
    {
        let path_expr = resolved_path.as_ref().unwrap_or(path_expr);
        let right = strip_parens(resolved_right.as_ref().unwrap_or(right));
        let Some(steps) = static_nav_steps(path_expr) else {
            return;
        };
        // A literal item (`.x = [.b, 1]`) has no node to copy, so its slot stays as it is.
        let (reads, sources, alone): (_, Vec<Option<(&OwnedValue, CommentTree)>>, _) = match right {
            Expr::Array(items) => {
                let mut reads = Vec::new();
                let mut sources = Vec::new();
                for item in comma_items(items) {
                    if matches!(item, Expr::Literal(_)) {
                        sources.push(None);
                        continue;
                    }
                    let Some(read) = static_nav_steps(item) else {
                        return;
                    };
                    // An absent node (`.x = [.b, .zz]`) adds no item in yq mode.
                    if owned_value_at(pristine_value, &meta_path_of(&read)).is_none() {
                        continue;
                    }
                    let Some(source) = node_at(&read) else {
                        return;
                    };
                    sources.push(Some(source));
                    reads.push(read);
                }
                (reads, sources, false)
            }
            _ => {
                // Of a comma, yq appends what its last result leaves.
                let Some(mut reads) = static_nav_targets(right, false) else {
                    return;
                };
                let Some(read) = reads.pop() else {
                    return;
                };
                let Some((read_value, node)) = node_at(&read) else {
                    return;
                };
                let (sources, alone) = match read_value {
                    OwnedValue::Array(items) => (
                        items
                            .iter()
                            .enumerate()
                            .map(|(i, item)| Some((item, node.at_index(i).clone())))
                            .collect(),
                        false,
                    ),
                    _ => (vec![Some((read_value, node))], true),
                };
                (vec![read], sources, alone)
            }
        };
        plans.push((steps, reads, sources, alone, from_start));
    }
    if !lone {
        let overlaps = |a: &[TreeStep<'_>], b: &[TreeStep<'_>]| {
            let (a, b) = (meta_path_of(a), meta_path_of(b));
            a.starts_with(&b) || b.starts_with(&a)
        };
        for (steps, ..) in &plans {
            for (other, reads, ..) in &plans {
                let unrelated = !overlaps(steps, other);
                if !(unrelated || meta_path_of(steps) == meta_path_of(other))
                    || reads.iter().any(|read| overlaps(read, steps))
                {
                    return;
                }
            }
        }
    }
    // Where each stage's elements go: after what its sequence held before it, or from the start.
    // A stage a later one rebuilds the sequence of (`.a += .c | .a = [.b]`) leaves nothing.
    let superseded: Vec<bool> = (0..plans.len())
        .map(|i| {
            plans[i + 1..]
                .iter()
                .any(|p| p.4 && meta_path_of(&p.0) == meta_path_of(&plans[i].0))
        })
        .collect();
    let mut held: Vec<(Vec<MetaPathStep>, usize)> = Vec::new();
    let mut slotted = Vec::with_capacity(plans.len());
    for ((steps, _, sources, alone, from_start), _) in
        plans.into_iter().zip(superseded).filter(|(_, s)| !s)
    {
        let at = meta_path_of(&steps);
        let earlier = held.iter().any(|(path, _)| *path == at);
        let start = if from_start {
            0
        } else if let Some((_, len)) = held.iter().find(|(path, _)| *path == at) {
            *len
        } else {
            let Some(OwnedValue::Array(old)) = owned_value_at(pristine_value, &at) else {
                return;
            };
            old.len()
        };
        let end = start + sources.len();
        match held.iter_mut().find(|(path, _)| *path == at) {
            Some((_, len)) => *len = end,
            None => held.push((at, end)),
        }
        slotted.push((steps, start, sources, alone, from_start, earlier));
    }
    for (at, len) in &held {
        if !matches!(owned_value_at(value, at), Some(OwnedValue::Array(new)) if new.len() == *len) {
            return;
        }
    }
    let rebuilt: Vec<Vec<MetaPathStep>> = slotted
        .iter()
        .filter(|(.., from_start, _)| *from_start)
        .map(|(steps, ..)| meta_path_of(steps))
        .collect();
    for (steps, start, sources, alone, from_start, earlier) in slotted {
        let at = meta_path_of(&steps);
        let Some(OwnedValue::Array(new)) = owned_value_at(value, &at) else {
            return;
        };
        let Some(added) = new.get(start..start + sources.len()) else {
            return;
        };
        if sources
            .iter()
            .zip(added)
            .any(|(source, a)| source.as_ref().is_some_and(|(v, _)| *v != a))
        {
            return;
        }
        // The sequence as this stage finds it: the document's, or what an earlier stage wrote.
        let found = if earlier {
            comment_tree_at_path(tree, &steps)
        } else {
            comment_tree_at_path(pristine, &steps)
        };
        // A comment inside a flow collection cannot be written on its element's line. A sequence
        // written from its first slot over a non-empty flow one stays flow (`.f = [.b]` over
        // `f: ['p']`); an empty one (`n: [] # nn`) becomes a block sequence without its comment.
        let old_items = match owned_value_at(pristine_value, &at) {
            Some(OwnedValue::Array(old)) => Some(old.len()),
            _ => None,
        };
        let written_flow = matches!(
            comment_tree_at_path(tree, &steps),
            Some(node @ CommentTree::Array(..)) if node.style() == "flow"
        );
        let flow = if from_start {
            written_flow && old_items.is_some_and(|len| len > 0)
        } else {
            start > 0 && found.is_some_and(|target| target.style() == "flow")
        };
        // No node for the target is a sequence with nothing to say: its first item is plain.
        let first_style = (!from_start && start > 0)
            .then(|| found.map_or("", |target| target.at_index(0).meta().style));
        // A sequence with no presentation of its own has no item nodes, nor may its parents.
        for depth in 0..=steps.len() {
            let prefix = &steps[..depth];
            let (Some(node), Some(held)) = (
                comment_tree_at_path_or_create_mut(tree, prefix),
                owned_value_at(value, &meta_path_of(prefix)),
            ) else {
                return;
            };
            unfold_members(node, held);
        }
        if from_start && written_flow && old_items == Some(0) && !sources.is_empty() {
            if let Some(node) = comment_tree_at_path_or_create_mut(tree, &steps) {
                node.meta_mut().style = "";
                node.meta_mut().comment = None;
            }
        }
        let mut steps = steps;
        for (slot, source) in (start..).zip(sources) {
            let Some((read, mut copy)) = source else {
                // A literal is written plain, not with the item it replaces.
                if from_start || rebuilt.contains(&at) {
                    steps.push(TreeStep::Index(slot));
                    if let Some(node) = comment_tree_at_path_or_create_mut(tree, &steps) {
                        *node = CommentTree::empty();
                    }
                    steps.pop();
                }
                continue;
            };
            strip_anchor_marks(&mut copy);
            if alone {
                match (read, first_style) {
                    (OwnedValue::String(_), Some(style)) => {
                        // yq writes the restyled string with no `!!str` of its own.
                        if copy.meta().tag() == Some("!!str") {
                            let meta = copy.take_meta();
                            *copy.meta_mut() = meta.with_tag(None);
                        }
                        copy.meta_mut().style = style;
                    }
                    // A mapping takes the collection style of the target's first item: flow after
                    // a `{..}` or `[..]`, block after a scalar or a block collection, and then
                    // its comment goes elsewhere. Into an empty sequence it keeps its own.
                    (OwnedValue::Object(_), Some(style)) => {
                        if style == "flow" {
                            copy.meta_mut().style = "flow";
                        } else {
                            copy.meta_mut().style = "";
                            copy.meta_mut().comment = None;
                        }
                    }
                    _ => {}
                }
            }
            if flow {
                copy.meta_mut().comment = None;
            }
            fit_copy_to_value(&mut copy, read);
            steps.push(TreeStep::Index(slot));
            if let Some(node) = comment_tree_at_path_or_create_mut(tree, &steps) {
                *node = copy;
            }
            steps.pop();
        }
    }
    *applied = true;
}

/// The items of a construction's comma (`[.b, 1, (.c, .d)]`), in order, parentheses dropped.
fn comma_items(expr: &Expr) -> Vec<&Expr> {
    match strip_parens(expr) {
        Expr::Comma(items) => items.iter().flat_map(comma_items).collect(),
        item => vec![item],
    }
}

/// The reads a plain assignment's right side copies into its targets, in the order yq writes
/// them: the one static read, or, in a lone assignment, a comma of them (`.c = (.a, .b)`, #8071)
/// that reads no node a target writes, so every read is the node as the document had it.
fn copied_reads<'e>(
    value_expr: &'e Expr,
    lone: bool,
    targets: &[Vec<TreeStep<'_>>],
) -> Option<Vec<Vec<TreeStep<'e>>>> {
    if let Some(steps) = static_nav_steps(value_expr) {
        return Some(vec![steps]);
    }
    if !lone || jq::walk::any_subexpr(value_expr, &mut |e| matches!(e, Expr::Literal(_))) {
        return None;
    }
    let reads = static_nav_targets(value_expr, true)?;
    let overlaps = |a: &[MetaPathStep], b: &[MetaPathStep]| a.starts_with(b) || b.starts_with(a);
    let written: Vec<_> = targets.iter().map(|steps| meta_path_of(steps)).collect();
    reads
        .iter()
        .all(|read| {
            let read = meta_path_of(read);
            written.iter().all(|target| !overlaps(&read, target))
        })
        .then_some(reads)
}

/// The node a plain assignment leaves at a target from a copy of `source`, the node that reads as
/// `read` (#5249, #5257): `meta` is the target's own as the write found it, and `old` the target's
/// node and value before the write, if it had one.
fn copied_node(
    target_meta: NodeMeta,
    source: &CommentTree,
    read: &OwnedValue,
    old: Option<(&CommentTree, &OwnedValue)>,
) -> CommentTree {
    let mut copy = source.clone();
    strip_anchor_marks(&mut copy);
    let mut meta = target_meta;
    if source.meta().comment.is_some() {
        meta.comment.clone_from(&source.meta().comment);
    }
    if matches!(copy, CommentTree::Leaf(_)) {
        meta = copied_scalar_presentation(meta, source, read, old);
    } else {
        if copied_container_takes_style(&copy, source, old.map(|(tree, _)| tree)) {
            meta.style = source.meta().style;
            meta = copied_container_tag(meta, source, old);
        }
        // The target's own same-line comment stays beside a copy written on that line, as it
        // does beside a scalar (`c: [1] # tc`), unless the source brings its own.
        if meta.comment.is_none() && meta.style == "flow" {
            meta.comment = old
                .map(|(tree, _)| tree)
                .filter(|tree| matches!(tree, CommentTree::Leaf(_)) || tree.style() == "flow")
                .and_then(|tree| tree.meta().comment.clone());
        }
    }
    *copy.meta_mut() = meta;
    copy
}

/// `expr` with the steps of its static navigation that only `root` can name resolved: each spelled
/// integer key ([`resolve_spelled_brackets`], #7999) and then each negative array index
/// ([`resolve_negative_indices`], #5407). `None` when it names neither.
fn resolve_static_steps(expr: &Expr, root: &OwnedValue, for_copy: bool) -> Option<Expr> {
    let spelled = resolve_spelled_brackets(expr, root, for_copy);
    let named = spelled.as_ref().unwrap_or(expr);
    resolve_negative_indices(named, root).or(spelled)
}

/// `expr` with each spelled integer key of its static navigation (`.m[0x1]`, `.s[01]`, #7999)
/// replaced by the step it names in `root`, as the evaluator reads it: the field of its text on a
/// mapping, the index of its value anywhere else. For the comment and quoting copy (`for_copy`,
/// #8071) a plain index on a mapping (`.m[1]`) names the field of its text the same way, and a
/// comma may nest or hold a branch with no spelled key; the alias passes resolve only a flat comma
/// of spelled navigation, as before #8071. `None` when it holds none, or one is reached
/// through a step this walk does not follow (only fields, indexes and pipes, parentheses and a
/// comma of them are), which [`static_nav_steps`] then reads as the index of its value.
fn resolve_spelled_brackets(expr: &Expr, root: &OwnedValue, for_copy: bool) -> Option<Expr> {
    /// `expr` rewritten, and the node it lands on (`None` past the document).
    fn walk<'v>(
        expr: &Expr,
        node: Option<&'v OwnedValue>,
        for_copy: bool,
    ) -> Option<(Expr, Option<&'v OwnedValue>)> {
        let child = |step: &Expr, node: Option<&'v OwnedValue>| match (step, node) {
            (Expr::Field(name), Some(OwnedValue::Object(fields))) => fields.get(name.as_str()),
            (Expr::Index { idx, .. }, Some(OwnedValue::Array(items))) => {
                items.get(resolved_index(*idx, items.len())?)
            }
            _ => None,
        };
        match expr {
            Expr::Identity => Some((Expr::Identity, node)),
            // An index on a mapping is the key of its text, as a spelled key is (`.m[1]`, #8071).
            Expr::Index { idx, key: None }
                if for_copy && *idx >= 0 && matches!(node, Some(OwnedValue::Object(_))) =>
            {
                let step = Expr::Field(idx.to_string());
                let next = child(&step, node);
                Some((step, next))
            }
            Expr::Field(_) | Expr::Index { .. } => Some((expr.clone(), child(expr, node))),
            Expr::Paren(inner) => walk(inner, node, for_copy).map(|(e, at)| (Expr::paren(e), at)),
            Expr::Pipe(stages) => {
                let mut out = Vec::with_capacity(stages.len());
                let mut at = node;
                for stage in stages {
                    let (e, next) = walk(stage, at, for_copy)?;
                    out.push(e);
                    at = next;
                }
                Some((Expr::pipe(out), at))
            }
            Expr::IndexExpr { .. } => {
                let (target, idx, text) = expr.spelled_int_bracket()?;
                let (target, at) = walk(target, node, for_copy)?;
                let step = match at {
                    Some(OwnedValue::Object(_)) => Expr::Field(text.to_string()),
                    _ => Expr::index(idx),
                };
                let next = child(&step, at);
                let resolved = if matches!(target, Expr::Identity) {
                    step
                } else {
                    Expr::pipe(vec![target, step])
                };
                Some((resolved, next))
            }
            _ => None,
        }
    }
    /// `expr` resolved when it is a comma of navigation, parenthesized or not and nested or not: a
    /// comma has no one node to continue from, so it is only taken whole, at the top
    /// (`(.m[0x1], (.m[01], .m[1])) = ...`). A branch with no spelled key is kept as it is written
    /// (`(.m[0x1], 1) = ...`, #8071): what it names is judged where it is read. Both only for the
    /// copy; otherwise every branch is walked, so a nested comma or a literal leaves it unresolved.
    fn top(expr: &Expr, root: &OwnedValue, for_copy: bool) -> Option<Expr> {
        match expr {
            Expr::Paren(inner) if matches!(**inner, Expr::Comma(_) | Expr::Paren(_)) => {
                top(inner, root, for_copy).map(Expr::paren)
            }
            Expr::Comma(items) => {
                let resolved = items
                    .iter()
                    .map(|item| match (for_copy, has_spelled(item, for_copy)) {
                        (true, true) => top(item, root, for_copy),
                        (true, false) => Some(item.clone()),
                        (false, _) => walk(item, Some(root), for_copy).map(|(e, _)| e),
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(Expr::Comma(resolved))
            }
            _ => walk(expr, Some(root), for_copy).map(|(e, _)| e),
        }
    }
    fn has_spelled(expr: &Expr, for_copy: bool) -> bool {
        jq::walk::any_subexpr(expr, &mut |e| {
            e.spelled_int_bracket().is_some()
                || (for_copy && matches!(e, Expr::Index { idx, key: None } if *idx >= 0))
        })
    }
    if !has_spelled(expr, for_copy) {
        return None;
    }
    top(expr, root, for_copy)
}

/// `expr` with each negative array index of its static navigation counted from the end of the
/// array in `root`, or `None` when it names none or one cannot be resolved (#5407).
///
/// Only a chain of fields and indices is read (`.a[-1]`, `.a.b[-2]`, a comma or parenthesis of
/// them); anything else stops the walk, and a negative index past it stays negative, which
/// [`static_nav_steps`] then declines.
fn resolve_negative_indices(expr: &Expr, root: &OwnedValue) -> Option<Expr> {
    match expr {
        Expr::Paren(inner) => {
            resolve_negative_indices(inner, root).map(|e| Expr::Paren(Box::new(e)))
        }
        Expr::Comma(items) => {
            let resolved: Vec<Option<Expr>> = items
                .iter()
                .map(|item| resolve_negative_indices(item, root))
                .collect();
            resolved.iter().any(Option::is_some).then(|| {
                Expr::Comma(
                    items
                        .iter()
                        .zip(resolved)
                        .map(|(item, new)| new.unwrap_or_else(|| item.clone()))
                        .collect(),
                )
            })
        }
        Expr::Pipe(stages) => {
            let mut current = Some(root);
            let mut changed = false;
            let mut out = Vec::with_capacity(stages.len());
            for stage in stages {
                match stage {
                    Expr::Field(name) => {
                        current = match current {
                            Some(OwnedValue::Object(map)) => map.get(name.as_str()),
                            _ => None,
                        };
                        out.push(stage.clone());
                    }
                    Expr::Index { idx, .. } => {
                        let array = match current {
                            Some(OwnedValue::Array(items)) => Some(items),
                            _ => None,
                        };
                        if *idx < 0 {
                            let len = i64::try_from(array?.len()).ok()?;
                            let resolved = len.checked_add(*idx).filter(|i| *i >= 0)?;
                            out.push(Expr::Index {
                                idx: resolved,
                                key: None,
                            });
                            current =
                                array.and_then(|items| items.get(usize::try_from(resolved).ok()?));
                            changed = true;
                        } else {
                            current =
                                array.and_then(|items| items.get(usize::try_from(*idx).ok()?));
                            out.push(stage.clone());
                        }
                    }
                    other => {
                        current = None;
                        out.push(other.clone());
                    }
                }
            }
            changed.then(|| Expr::Pipe(out.into()))
        }
        _ => None,
    }
}

/// What a scalar copied by a plain assignment takes of the source's quoting and explicit tag
/// (#5257), given the target as it was before the write. `meta` is the target's meta as the
/// write left it (its own comment, and the quoting and tag it kept).
///
/// go-yaml's `Set` takes the source's style when the target is new, is not a scalar, is written
/// plain with no tag, or changes type (`str` to `int`), and otherwise keeps its own, so
/// `.c = .b` over `c: "old"` stays double-quoted whatever `b` was and over `c: old` becomes
/// `b`'s `'q'`. The tag is the source's, except that a custom tag on the target stays
/// (`!foo old` takes `b: x` as `!foo x`). A custom tag does not count towards the type: it is
/// the type of the text, as for an untagged scalar.
fn copied_scalar_presentation(
    meta: NodeMeta,
    source: &CommentTree,
    read: &OwnedValue,
    old: Option<(&CommentTree, &OwnedValue)>,
) -> NodeMeta {
    fn scalar_type<'a>(tree: &'a CommentTree, value: &OwnedValue) -> &'a str {
        match tree.meta().tag() {
            Some(tag) if !is_custom_tag(tag) => tag,
            _ => core_tag_of(value),
        }
    }
    let old_scalar = old.filter(|(tree, value)| {
        matches!(tree, CommentTree::Leaf(_))
            && !matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_))
    });
    let takes_style = match old_scalar {
        None => true,
        Some((tree, value)) => copy_takes_style(
            tree.meta().style.is_empty() && tree.meta().tag().is_none(),
            scalar_type(tree, value),
            scalar_type(source, read),
        ),
    };
    let tag = copied_tag(
        old_custom_tag(old),
        source.meta().tag(),
        meta.tag(),
        takes_style,
    )
    .map(str::to_string);
    let meta = if takes_style {
        meta.with_style(source.meta().style)
    } else {
        meta
    };
    meta.with_tag(tag)
}

/// Whether go-yaml's `Set` takes the source scalar's style: the target is written plain with no
/// tag, or the copy changes its type.
fn copy_takes_style(target_is_plain: bool, target_type: &str, source_type: &str) -> bool {
    target_is_plain || target_type != source_type
}

/// The explicit tag a copy over a scalar leaves: a custom tag on the target stays, a custom one on
/// the source comes across whatever the quoting does, and a core one only rides along with the
/// style that spells it, so the target otherwise keeps `kept`.
fn copied_tag<'a>(
    target_custom: Option<&'a str>,
    source: Option<&'a str>,
    kept: Option<&'a str>,
    takes_style: bool,
) -> Option<&'a str> {
    match (target_custom, source) {
        (Some(tag), _) => Some(tag),
        (None, Some(tag)) if is_custom_tag(tag) => Some(tag),
        (None, tag) if takes_style => tag,
        (None, _) => kept,
    }
}

/// A custom tag on the target node as it was before the write, which a copy leaves in place.
fn old_custom_tag<'a>(old: Option<(&'a CommentTree, &OwnedValue)>) -> Option<&'a str> {
    old.and_then(|(tree, _)| tree.meta().tag())
        .filter(|tag| is_custom_tag(tag))
}

/// Whether a container copied by a plain assignment takes the source's style and tag, as opposed
/// to keeping the target's own (#5257). Same rule as for a scalar: the source's when the target
/// is new, an alias, empty, of another kind or of another type (a tag names a container's type),
/// or is block-styled with no tag; so a flow `[1]` over a plain block `c` is flow, over
/// `c: !!seq` with its block layout it is block, and over a flow `c` it is flow.
fn copied_container_takes_style(
    copy: &CommentTree,
    source: &CommentTree,
    old: Option<&CommentTree>,
) -> bool {
    // A `Silent` tree never reaches a plain assignment's copy: the snapshot is not collapsed
    // for one (`assign_reads_tree_by_shape`).
    let kind = match copy {
        CommentTree::Array(..) => "!!seq",
        CommentTree::Object(..) => "!!map",
        CommentTree::Leaf(_) | CommentTree::Silent(_) => return false,
    };
    let non_empty_of_kind = |old: &CommentTree| match (old, copy) {
        (CommentTree::Array(_, items), CommentTree::Array(..)) => !items.is_empty(),
        (CommentTree::Object(_, fields, _), CommentTree::Object(..)) => !fields.is_empty(),
        _ => false,
    };
    match old {
        Some(old) if old.alias_name().is_none() && non_empty_of_kind(old) => {
            old.meta().tag().unwrap_or(kind) != source.meta().tag().unwrap_or(kind)
                || (old.meta().style.is_empty() && old.meta().tag().is_none())
        }
        _ => true,
    }
}

/// The tag a container copied by a plain assignment takes (#5257): the source's, unless the
/// target already carried a custom tag, which stays (`c: !bar [9]` takes `b: [1]` as `!bar [1]`).
fn copied_container_tag(
    meta: NodeMeta,
    source: &CommentTree,
    old: Option<(&CommentTree, &OwnedValue)>,
) -> NodeMeta {
    let tag = old_custom_tag(old).or_else(|| source.meta().tag());
    meta.with_tag(tag.map(str::to_string))
}

/// Drop every anchor declaration and alias mark at or under `node`.
fn strip_anchor_marks(node: &mut CommentTree) {
    if node.anchor_mark().is_some() {
        node.meta_mut().clear_alias_mark();
    }
    match node {
        CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
        CommentTree::Array(_, items) => items.iter_mut().for_each(strip_anchor_marks),
        CommentTree::Object(_, fields, keys) => {
            fields.values_mut().for_each(strip_anchor_marks);
            for km in keys.values_mut() {
                km.shadows_mut().iter_mut().for_each(strip_anchor_marks);
            }
        }
    }
}

mod spellings;
use spellings::*;

/// One step of the path a resolved `Expr::MetaAssign` write (#798) addresses
/// in a result document -- owned rather than borrowed from the AST like
/// [`TreeStep`], because it comes out of evaluating `path(TARGET)` against
/// the document, not out of the target's syntax. That is what lets `.[]`,
/// `..`, `.a[-1]` and a computed `.[(.i)]` resolve at every candidate the
/// same way a static `.a.b` does (real yq writes every candidate:
/// `.[] line_comment = "hi"` on `a: 1\nb: 2` => `a: 1 # hi` / `b: 2 # hi`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum MetaPathStep {
    Key(String),
    Index(usize),
}

/// The concrete effect of one resolved `Expr::MetaAssign` write (#798),
/// computed once by [`resolve_meta_assign_writes`] before any per-result
/// `CommentTree` exists to mutate.
enum MetaEffect {
    /// The stored comment text (see [`meta_comment_text`]), or `None` to
    /// clear -- an empty-string RHS, matching `comments=""`'s clearing
    /// behaviour (live-verified against pinned yq: `.a line_comment = ""`
    /// on `a: 1 # x` => `a: 1`).
    LineComment(Option<String>),
    Style(&'static str),
    /// `... style = "x"` on the keys of the mapping at the write's path (#7069), those it had when
    /// the write ran: see [`restyle_keys`].
    KeyStyle {
        style: &'static str,
        keys: Vec<String>,
    },
    /// `tag = "!!str"` (#2796): the text the right-hand side gave, applied as go-yaml's encoder
    /// does ([`apply_tag`]): written unless it is the tag the scalar resolves to anyway, and
    /// `!!str` quotes a scalar that would read back as another type. An empty text clears the tag.
    Tag(String),
    /// `None` clears the anchor (live-verified: `.a anchor = ""` on
    /// `a: &z 1` => `a: 1`).
    Anchor(Option<String>),
    /// `explode(f)` (#5483, #8721): clears anchor/alias marks AND any folded `<<` merge record on
    /// the node, unlike plain `anchor = ""` which leaves `<<` merges intact.
    Explode,
    /// `alias = "x"` (#5483): the node becomes a `*x` of the anchor `x`. Only the mark is written:
    /// the node keeps its value, and [`enforce_anchor_soundness`] keeps `*x` only where an earlier
    /// `&x` holds an identical value, so an alias of nothing prints as the value it has, where yq
    /// prints a `*x` it cannot read back. An empty text writes nothing (yq leaves the node alone).
    Alias(String),
    /// `head_comment = ""`, `foot_comment = ""` and `comments = ""` (#2796): drop the
    /// standalone head lines, the trailing line comment and/or the standalone foot lines of
    /// the node. Only the clearing form is supported; see [`apply_clear`] for where each slot
    /// lives in the comment tree.
    Clear {
        head: bool,
        line: bool,
        foot: bool,
    },
    /// `. head_comment = "x"`, `. foot_comment = "x"` and `. comments = "x"` on the document root
    /// (#2796): replace its standalone head and/or foot lines (and, for `comments`, its line
    /// comment, which only a flow or empty container prints). The lines are the rendered
    /// `# ` lines; a scalar root takes none of it, as in yq.
    SetRoot {
        head: Option<Vec<String>>,
        foot: Option<Vec<String>>,
        line: Option<String>,
    },
    /// `.a.b head_comment = "x"` and friends on a scalar mapping value or sequence item in a
    /// block collection (#2796). yq prints what is set on such a node where go-yaml's emitter
    /// flushes it, not above or below the node: see [`apply_set_entry`].
    SetEntry {
        head: Option<Vec<String>>,
        foot: Option<Vec<String>>,
        line: Option<String>,
    },
    /// `(.a | key) head_comment = "x"` and friends: the mapping key's own head, foot and line
    /// comment (#2796), which is what yq keeps above and below an entry. See [`apply_set_key`].
    SetKey {
        head: Option<Vec<String>>,
        foot: Option<Vec<String>>,
        line: Option<String>,
    },
}

/// One resolved metadata write: which node, and what to do to it.
struct ResolvedMetaWrite {
    /// The assignment this write came from, among those of the pipe (#2796): the targets of one
    /// `PATHS head_comment = "x"` share it, and are judged against the comments the pipe had
    /// before it, not against what its own earlier targets deposited.
    batch: usize,
    path: Vec<MetaPathStep>,
    /// The write addresses the mapping *key* node of the member at `path` (`...` visits those;
    /// `..` and a path do not) rather than its value (#2796). For [`MetaEffect::KeyStyle`] it is
    /// every key of the mapping at `path` (#7069).
    on_key: bool,
    effect: MetaEffect,
}

/// The [`MetaSlot`]s this write pass can actually apply. `tag` already errors from
/// `eval_meta_assign` (`src/jq/eval.rs`) during the real evaluation this
/// pass runs *before* -- nothing to resolve for it here, and reporting
/// again would double the diagnostic. `head_comment`/`foot_comment`/`comments` apply only as
/// the clearing form `= ""` (#2796); a non-empty text is reported from here.
#[derive(Clone, Copy)]
enum WritableSlot {
    LineComment,
    Style,
    Anchor,
    /// `explode(f)` (#5483, #8721): see [`MetaEffect::Explode`].
    Explode,
    /// `alias = "x"` (#5483): see [`MetaEffect::Alias`].
    Alias,
    /// `tag = "!!str"` (#2796): see [`MetaEffect::Tag`].
    Tag,
    HeadComment,
    FootComment,
    Comments,
    /// `line_comment` aimed at a mapping key node (`...` only, #2796); never produced by
    /// [`WritableSlot::of`].
    KeyLineComment,
}

impl WritableSlot {
    fn of(slot: MetaSlot) -> Option<Self> {
        match slot {
            MetaSlot::LineComment => Some(Self::LineComment),
            MetaSlot::Style => Some(Self::Style),
            MetaSlot::Anchor => Some(Self::Anchor),
            MetaSlot::Explode => Some(Self::Explode),
            MetaSlot::Alias => Some(Self::Alias),
            MetaSlot::HeadComment => Some(Self::HeadComment),
            MetaSlot::FootComment => Some(Self::FootComment),
            MetaSlot::Comments => Some(Self::Comments),
            MetaSlot::Tag => Some(Self::Tag),
            // A key rename is a write to the value, done by the evaluator (#6089).
            MetaSlot::KeyName => None,
        }
    }
}

/// Real yq's accepted `style =` vocabulary, live-verified against pinned
/// v4.53.3 (`unknown style bogus` for anything else). Every name in it renders
/// in the DOM emitter: `literal`/`folded` since #2707, `tagged` since #4066.
fn validate_style(s: &str) -> Option<&'static str> {
    match s {
        "" => Some(""),
        "flow" => Some("flow"),
        "double" => Some("double"),
        "single" => Some("single"),
        "literal" => Some("literal"),
        "folded" => Some("folded"),
        "tagged" => Some("tagged"),
        _ => None,
    }
}

/// The text a `line_comment = s` write stores in `NodeMeta.comment`, or
/// `None` for a clearing write.
///
/// `NodeMeta.comment` holds the raw trailing text *with* its leading `# `
/// (see `line_comment_raw_checked`'s own `strip_prefix("# ")` on the read
/// side, and [`trailing_comment_suffix`], which adds only the separating
/// space) -- not bare text. A multi-line `s` is stored one rendered comment
/// line per `\n`, exactly as real yq's go-yaml emitter renders it
/// (live-verified against pinned v4.53.3, every rule below):
///
/// - a line already starting with `#` is kept verbatim (`"#raw"` renders
///   `a: 1 #raw`, not `# #raw`); any other non-empty line gets `# `
///   (`"  #x"` renders `#   #x`);
/// - an empty line stays empty (`"m\n\nl"` renders a blank line between the
///   two comment lines, not `#`);
/// - trailing newlines are dropped (`"m\n"` and `"m\n\n"` both render
///   `# m`), a leading one is not (`"\nl"` renders an empty first line, so
///   the value's line ends in the separating space alone);
/// - `""` clears.
///
/// The per-line indentation and real yq's blank line before a top-level
/// continuation are the emitter's business -- see [`trailing_comment_suffix`].
fn meta_comment_text(s: &str) -> Option<String> {
    let s = s.trim_end_matches('\n');
    if s.is_empty() {
        return None;
    }
    Some(
        s.split('\n')
            .map(|line| {
                if line.is_empty() || line.starts_with('#') {
                    line.to_string()
                } else {
                    format!("# {line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// The anchor name an `anchor = s` write declares (`None` clears), or real
/// yq's own refusal for a name its emitter cannot write.
///
/// The rule is go-yaml's emitter check as measured on pinned v4.53.3, not
/// YAML 1.2's anchor grammar: every printable ASCII byte is accepted
/// (`x+y`, `x/y`, `x@y`, `x?y`, `x'y`, `x"y`, `x#y`, `&x`, `*x`, ... all
/// emit) except the flow indicators `,`/`[`/`]`/`{`/`}`, the mapping
/// indicator `:`, and whitespace; a non-ASCII name (`ü`, `€`) is refused
/// too. Refusing matters: the emitter would otherwise write `&bad name 1`
/// for `"bad name"` and change the value on read-back.
fn meta_anchor_name(s: &str) -> Result<Option<String>, EvalError> {
    anchor_or_alias_name(s, "anchor")
}

/// The anchor name an `alias = s` write points at (#5483; `None` for an empty text, which yq
/// leaves alone, unlike `anchor = ""`, which clears), or real yq's refusal. The emitter checks an
/// alias name by the same rule as an anchor name ([`meta_anchor_name`]): `x y`, `a,b`, `a:b` and
/// `é` are refused, `&q`, `*q` and `5` (the text of a number) are accepted. Every row is captured
/// from yq v4.53.3.
fn meta_alias_name(s: &str) -> Result<Option<String>, EvalError> {
    anchor_or_alias_name(s, "alias")
}

/// [`meta_anchor_name`]'s rule for a name of the given kind (`anchor` or `alias`).
fn anchor_or_alias_name(s: &str, kind: &str) -> Result<Option<String>, EvalError> {
    if s.is_empty() {
        return Ok(None);
    }
    let valid = s
        .bytes()
        .all(|b| b.is_ascii_graphic() && !matches!(b, b',' | b'[' | b']' | b'{' | b'}' | b':'));
    if valid {
        Ok(Some(s.to_string()))
    } else {
        // Real yq's exact text, doubled `yaml: ` prefix included.
        Err(EvalError::new(format!(
            "yaml: yaml: {kind} value must contain valid characters only"
        )))
    }
}

/// The plain (unquoted) YAML spelling of a non-string scalar, or `None` for
/// a string or a container. Used by a `style = "double"`/`"single"` write
/// to turn the scalar *into* that string, which is what real yq's output
/// amounts to (live-verified: `.a style = "double"` on `a: 1` / `a: true` /
/// `a: null` / `a: 1.50` / `a: 1e3` prints `"1"` / `"true"` / `"null"` /
/// `"1.50"` / `"1e3"` -- the source spelling, quoted -- and the result
/// reads back as a string in both tools). Done to the value rather than in
/// the emitter so that an *existing* non-string scalar whose cursor reports
/// a quoted style (`a: !!int "5"`, #747) keeps rendering as it does today.
fn plain_scalar_text(value: &OwnedValue) -> Option<String> {
    match value {
        OwnedValue::SpelledScalar(_, text) => Some(text.to_string()),
        OwnedValue::Null => Some("null".to_string()),
        OwnedValue::Bool(b) => Some(b.to_string()),
        OwnedValue::Int(n) => Some(n.to_string()),
        OwnedValue::Float(f) if f.is_nan() || f.is_infinite() => {
            Some(nonfinite_display_string::<YqSemantics>(*f).to_string())
        }
        OwnedValue::Float(f) => Some(format_float_yq_yaml(*f)),
        OwnedValue::NumberLiteral(_, literal) => Some(literal.to_string()),
        OwnedValue::String(_) | OwnedValue::Array(_) | OwnedValue::Object(_) => None,
    }
}

/// The [`MetaPathStep`] path named by one output of `path(TARGET)`, or
/// `None` for a path component that isn't a key or an index. A negative
/// index is resolved against the array it indexes in `current` (`.a[-1]`
/// on `a: [1, 2]` is `["a", 1]`; real yq writes the last element), and
/// stays unresolvable -- `None` -- when there is no array there yet or it
/// is too short.
fn meta_path_from_value(path: &OwnedValue, current: &OwnedValue) -> Option<Vec<MetaPathStep>> {
    let OwnedValue::Array(steps) = path else {
        return None; // patchcov: coverage tolerate-line reason="unreachable: `path` is always the raw output of the `path(TARGET)` builtin evaluated a few lines up in `resolve_one_meta_assign` -- `path/1` is a jq/yq language invariant that always answers an array of path components (see `Expr::Builtin(Builtin::PathNoArg) => Ok(Some(OwnedValue::Array(..)))` in eval_generic.rs), never any other shape (#798)"
    };
    let mut out = Vec::with_capacity(steps.len());
    for step in steps {
        // #4079: a numeric, boolean or `null` component that lands on a mapping is the member
        // whose key has that text (`.a[1] style = "double"` on `a: {1: y}`), as yq reads it.
        if !matches!(step, OwnedValue::String(_)) {
            if let (Some(OwnedValue::Object(_)), Some(text)) =
                (owned_value_at(current, &out), plain_scalar_text(step))
            {
                out.push(MetaPathStep::Key(text));
                continue;
            }
        }
        let step = match step {
            OwnedValue::String(k) => MetaPathStep::Key(k.to_string()),
            OwnedValue::Int(i) if *i >= 0 => MetaPathStep::Index(*i as usize),
            OwnedValue::Int(i) => {
                let Some(OwnedValue::Array(items)) = owned_value_at(current, &out) else {
                    return None;
                };
                MetaPathStep::Index(usize::try_from(items.len() as i64 + *i).ok()?)
            }
            _ => return None,
        };
        out.push(step);
    }
    Some(out)
}

/// Navigate `value` by a [`MetaPathStep`] path.
fn owned_value_at<'v>(value: &'v OwnedValue, path: &[MetaPathStep]) -> Option<&'v OwnedValue> {
    let mut node = value;
    for step in path {
        node = match (node, step) {
            (OwnedValue::Object(fields), MetaPathStep::Key(k)) => fields.get(k)?,
            (OwnedValue::Array(items), MetaPathStep::Index(i)) => items.get(*i)?,
            _ => return None,
        };
    }
    Some(node)
}

/// [`owned_value_at`], mutably.
fn owned_value_at_mut<'v>(
    value: &'v mut OwnedValue,
    path: &[MetaPathStep],
) -> Option<&'v mut OwnedValue> {
    let mut node = value;
    for step in path {
        node = match (node, step) {
            (OwnedValue::Object(fields), MetaPathStep::Key(k)) => fields.get_mut(k)?,
            (OwnedValue::Array(items), MetaPathStep::Index(i)) => items.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(node)
}

/// [`evaluate_input`], but reporting nothing: `None` for any uncaught
/// error/`break`/`halt` (a partial result counts as one), `Some(outputs)`
/// otherwise. For the metadata write pass's own re-evaluation of pipe
/// stages the real evaluation is about to run anyway -- whatever fails
/// there is reported *there*, once, not a second time here. The same goes
/// for `debug`, `stderr` and `halt_error` output, which is muted (#2709): do
/// not use this for an evaluation whose side effects are the real ones.
fn evaluate_input_quiet(input: &OwnedValue, expr: &jq::Expr) -> Option<Vec<OwnedValue>> {
    // #7025: `system(..)` starts a program, and a probe is a run the real evaluation repeats: it is
    // the real evaluation's alone (`.c = system("cmd")` runs `cmd` once, as yq does).
    if jq::walk::any_subexpr(expr, &mut |e| {
        matches!(e, jq::Expr::Builtin(jq::Builtin::System(..)))
    }) {
        return None;
    }
    let doc = input
        .reindexed_without_provenance::<jq::JqSemantics>()
        .ok()
        .map(std::rc::Rc::new)?;
    // The real evaluation runs this stage again and must be the only one to fire its side
    // effects: `debug`, `stderr` and `halt_error` nested in the stage would otherwise write twice
    // (#2709). The conversion is inside the mute too -- a lazy result can still run a builtin.
    jq::with_stderr_muted(
        || match jq::eval_reindexed_document::<YqSemantics>(expr, &doc) {
            QueryResult::One(v) => generic_to_owned::<YqSemantics, _>(&v).ok().map(|v| vec![v]),
            QueryResult::OneCursor(c) => generic_to_owned::<YqSemantics, _>(&c.value())
                .ok()
                .map(|v| vec![v]),
            QueryResult::Many(vs) => vs
                .iter()
                .map(generic_to_owned::<YqSemantics, _>)
                .collect::<Result<_, _>>()
                .ok(),
            QueryResult::None => Some(Vec::new()),
            QueryResult::Owned(v) => Some(vec![v]),
            QueryResult::ManyOwned(vs) => Some(vs),
            QueryResult::Error(_)
            | QueryResult::Break(_)
            | QueryResult::Halt(_)
            | QueryResult::Partial(..) => None,
        },
    )
}

/// How many `Expr::MetaAssign` nodes `expr` contains anywhere, so
/// [`resolve_meta_assign_writes`] can tell a top-level pipe stage it
/// resolved from one buried somewhere it doesn't descend (a `reduce` body,
/// an `as` binding's body, a `def`, ...) and refuse the latter out loud
/// rather than silently leaving it a no-op.
fn count_meta_assigns(expr: &Expr) -> usize {
    // A key rename (#6089) is a value write the evaluator did: nothing to resolve here.
    // An identity-targeted style/comment/anchor/alias assignment inside `omit(keys)` (#8266)
    // operates on temporary key nodes and is lowered by the evaluator directly; `tag =` and
    // non-identity writes inside `omit(keys)` stay counted.
    jq::walk::count_subexpr_outside_omit_keys(expr, &mut |e| {
        matches!(
            e,
            Expr::MetaAssign { slot, .. } if *slot != MetaSlot::KeyName
        )
    })
}

/// The names of the `def`s [`flatten_pipe_stages`] looks through, so a stage calling one can be
/// told from one that does not.
fn leading_def_names<'e>(expr: &'e Expr, out: &mut Vec<&'e str>) {
    match expr {
        Expr::Paren(inner) | Expr::Optional(inner) => leading_def_names(inner, out),
        Expr::Pipe(stages) => stages.iter().for_each(|s| leading_def_names(s, out)),
        Expr::FuncDef { name, then, .. } => {
            out.push(name);
            leading_def_names(then, out);
        }
        _ => {}
    }
}

/// Is a stage nothing but navigation (`.a`, `.[0]`, `.[]`, `..`, and pipes of them)?
fn is_navigation_stage(stage: &Expr) -> bool {
    match stage {
        Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys => true,
        // A spelled integer key (`.[0x1]`, #7999) is a field or an index.
        Expr::IndexExpr { .. } => stage.spelled_int_bracket().is_some(),
        // `Paren`, `Optional` and `Pipe` never reach here: `flatten_pipe_stages` has already
        // looked through them.
        _ => false,
    }
}

/// Does `expr` have a top-level metadata write that comes after a navigation stage, or after a
/// stage that calls a `def` (#2679)?
fn meta_write_behind_navigation(expr: &Expr) -> bool {
    let (_, expr) = peel_yq_key_context_binds(expr);
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    let Some(first_write) = stages
        .iter()
        .position(|s| reachable_meta_assigns(&[*s]) > 0)
    else {
        return false;
    };
    let mut defs = Vec::new();
    leading_def_names(expr, &mut defs);
    stages[..first_write]
        .iter()
        .any(|s| is_navigation_stage(s) || calls_any_def(s, &defs))
}

/// Does `stage` call one of the `def`s named in `defs`?
fn calls_any_def(stage: &Expr, defs: &[&str]) -> bool {
    jq::walk::any_subexpr(
        stage,
        &mut |e| matches!(e, Expr::FuncCall { name, .. } if defs.contains(&name.as_str())),
    )
}

/// The top-level pipe stages of `expr`, flattened through `Paren`/
/// `Optional`/`Shared` and a leading `def`'s `then` -- the same shapes
/// [`is_alias_sensitive_assign`]'s `is_shape_preserving` sees through, so a
/// metadata write it admitted is a stage here.
fn flatten_pipe_stages<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::Paren(inner) | Expr::Optional(inner) => flatten_pipe_stages(inner, out),
        Expr::Shared(inner) => flatten_pipe_stages(inner, out), // patchcov: coverage tolerate-line reason="unreachable: `resolve_meta_assign_writes` runs `expr` through this before any evaluation begins (see its own doc comment), and `Expr::Shared` is never constructed by the parser -- only at eval time, by function-call argument substitution (`substitute_func_param` in eval.rs) -- so a pre-evaluation AST can never contain one here (#798)"
        Expr::Pipe(stages) => stages.iter().for_each(|s| flatten_pipe_stages(s, out)),
        Expr::FuncDef { then, .. } => flatten_pipe_stages(then, out),
        _ => out.push(expr),
    }
}

/// Whether a pipe stage passes its input through as its output unchanged,
/// so [`resolve_meta_assign_writes`] needn't re-evaluate it to know the
/// document the next stage sees -- and, for `debug`, *mustn't*: its side
/// effect would print a second time.
fn is_value_identity_stage(stage: &Expr) -> bool {
    matches!(
        stage,
        Expr::Identity | Expr::Builtin(Builtin::Debug | Builtin::DebugMsg(_))
    )
}

/// Whether `builtin` answers a metadata slot of the node it is evaluated at: the cursor
/// metadata set the evaluator shares, plus whether a node is an alias and which file it is from.
fn is_node_metadata_slot(builtin: &Builtin) -> bool {
    matches!(
        builtin,
        Builtin::Kind
            | Builtin::FileIndex
            | Builtin::Filename
            | Builtin::Anchor
            | Builtin::Alias
            | Builtin::Style
            | Builtin::Line
            | Builtin::Column
            | Builtin::DocumentIndex
            | Builtin::LineComment
            | Builtin::HeadComment
            | Builtin::FootComment
    )
}

/// Whether a write's left side reads node metadata to choose its nodes (#5479).
///
/// A metadata builtin as the last stage of the path (`(.a | key | line_comment) = "x"`) is the
/// slot being written, which has its own route, so it does not count. One anywhere else
/// (`select(style == "double")`, `if anchor != "" then . else empty end`) does.
fn selects_by_node_metadata(target: &Expr) -> bool {
    fn ends_in_slot(expr: &Expr) -> bool {
        match expr {
            Expr::Paren(inner) => ends_in_slot(inner),
            Expr::Pipe(stages) => stages.last().is_some_and(ends_in_slot),
            Expr::Builtin(builtin) => is_node_metadata_slot(builtin),
            _ => false,
        }
    }
    !ends_in_slot(target)
        && (jq::walk::uses_cursor_metadata_builtins(target)
            || jq::walk::any_subexpr(target, &mut |e| {
                matches!(
                    e,
                    Expr::Builtin(Builtin::Kind | Builtin::FileIndex | Builtin::Filename)
                )
            }))
}

/// Whether `target` names a tag the owned value can answer wrongly for a plain timestamp: it is
/// `!!timestamp` to the cursor and `!!str` to the owned value, and no other comparison differs
/// (#8103).
fn compares_a_timestamp_tag(target: &Expr) -> bool {
    jq::walk::any_subexpr(
        target,
        &mut |e| matches!(e, Expr::Literal(Literal::String(tag)) if matches!(tag.as_ref(), "!!str" | "!!timestamp")),
    )
}

/// Whether the document holds a plain timestamp, asked of the cursor's own `tag`.
fn holds_timestamp<W: AsRef<[u64]> + Clone>(cursor: YamlCursor<'_, W>) -> bool {
    let tags = cursor_answers(cursor, &[&Expr::RecursiveDescent], Builtin::Tag);
    tags.is_some_and(|tags| {
        tags.iter()
            .any(|tag| matches!(tag, OwnedValue::String(tag) if tag == "!!timestamp"))
    })
}

/// Whether a write's left side reads `tag` only to compare it with the tag of a node that holds no
/// nodes (#6895): the node's own tag (`!Ref`) is what yq compares, and the owned document answers the
/// core tag of its value (`!!str`), which selects a custom-tagged scalar wrongly. Resolving on the
/// cursor writes literal paths, which targets that nest (`select(tag == "!!map")` renaming every
/// level) cannot take, so a comparison with `!!map` or `!!seq`, and any other read of `tag`, keeps the
/// owned route. The caller also asks for a document that has an explicit tag, or a plain timestamp.
fn selects_by_tag(target: &Expr) -> bool {
    let mut tag_reads = 0usize;
    let mut scalar_compares = 0usize;
    jq::walk::any_subexpr(target, &mut |e| {
        match e {
            Expr::Builtin(Builtin::Tag | Builtin::Type) => tag_reads += 1,
            Expr::Compare { left, right, .. } => {
                let literal = match (left.as_ref(), right.as_ref()) {
                    (
                        Expr::Builtin(Builtin::Tag | Builtin::Type),
                        Expr::Literal(Literal::String(tag)),
                    )
                    | (
                        Expr::Literal(Literal::String(tag)),
                        Expr::Builtin(Builtin::Tag | Builtin::Type),
                    ) => Some(tag.as_ref()),
                    _ => None,
                };
                if literal.is_some_and(|tag: &str| !matches!(tag, "!!map" | "!!seq")) {
                    scalar_compares += 1;
                }
            }
            _ => {}
        }
        false
    });
    tag_reads > 0 && tag_reads == scalar_compares
}

/// `expr` with the left side of its write (or the argument of its `del`) replaced by what
/// `retarget` makes of it, or `None` when `expr` is not a write or `retarget` declines (#5479).
fn retarget_write(expr: &Expr, retarget: &mut dyn FnMut(&Expr) -> Option<Expr>) -> Option<Expr> {
    Some(match expr {
        Expr::Paren(inner) => retarget_write(inner, retarget)?,
        Expr::Assign { path, value } => Expr::Assign {
            path: Box::new(retarget(path)?),
            value: value.clone(),
        },
        Expr::Update { path, filter } => Expr::Update {
            path: Box::new(retarget(path)?),
            filter: filter.clone(),
        },
        Expr::CompoundAssign { op, path, value } => Expr::CompoundAssign {
            op: *op,
            path: Box::new(retarget(path)?),
            value: value.clone(),
        },
        Expr::AlternativeAssign { path, value } => Expr::AlternativeAssign {
            path: Box::new(retarget(path)?),
            value: value.clone(),
        },
        Expr::MetaAssign {
            target,
            slot,
            value,
            is_update,
        } => Expr::MetaAssign {
            target: Box::new(retarget(target)?),
            slot: *slot,
            value: value.clone(),
            is_update: *is_update,
        },
        Expr::Builtin(Builtin::Del(paths)) => {
            Expr::Builtin(Builtin::Del(Box::new(retarget(paths)?)))
        }
        _ => return None,
    })
}

/// The navigation `.a.b[0]` for one resolved `path()` result, or `None` for a path with a step
/// that is not a string or an integer.
///
/// Plain field and index steps rather than `getpath(...)`: a write takes a thousand of these in
/// one pass, where the same number of `getpath` targets cost time quadratic in their count.
fn navigation_for(path: &OwnedValue) -> Option<Expr> {
    let OwnedValue::Array(steps) = path else {
        return None;
    };
    let mut stages = Vec::with_capacity(steps.len());
    for step in steps {
        stages.push(match step {
            OwnedValue::String(key) => Expr::Field(key.to_string()),
            OwnedValue::Int(idx) => Expr::Index {
                idx: *idx,
                key: None,
            },
            _ => return None,
        });
    }
    Some(match stages.len() {
        0 => Expr::Identity,
        1 => stages.remove(0),
        _ => Expr::Pipe(stages.into()),
    })
}

/// A write whose left side selects nodes by what only the document knows about them
/// (`(.. | select(style == "double")) style = "single"`) resolved to the literal paths of the
/// nodes it selects (#5479).
///
/// A write resolves its left side against the owned document, which holds values and nothing
/// else, so every metadata builtin answers its empty default there and the selection matches
/// nothing: the write was a silent no-op, where the read of the same expression selects
/// correctly because it runs against the cursor. This asks the cursor for `<left side> | path`
/// and rewrites the left side into the navigation to each path (`empty` for none), which the
/// write handles like any other literal target.
///
/// Only a write the document is the input of: the whole expression, or the first stage of a
/// pipe. A later stage reads the document the stages before it left, which has no cursor.
///
/// A `def` in front of the program keeps the write below it the document's: it is resolved with
/// the definitions in scope of the cursor's query (#8054), so `def f: style == ""; del(.[] |
/// select(f))` (`--jq-extensions`) keeps the quoted scalars, as `del(.[] | select(style == ""))`
/// does in yq.
///
/// `None` when that write's left side selects by no metadata or its paths cannot be resolved (an
/// error, or a key that is not a string or an integer), in which case the write runs as written.
fn resolve_metadata_write_targets<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    resolve_metadata_write_targets_in(cursor, expr, &[])
}

/// [`resolve_metadata_write_targets`] below `defs`, outermost first (#8054, #9297).
fn resolve_metadata_write_targets_in<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    defs: &[&Expr],
) -> Option<Expr> {
    if let Expr::FuncDef {
        name,
        params,
        body,
        then,
        ..
    } = expr
    {
        let mut scope = defs.to_vec();
        scope.push(expr);
        let then = resolve_metadata_write_targets_in(cursor, then, &scope)?;
        return Some(Expr::FuncDef {
            name: name.clone(),
            params: params.clone(),
            body: body.clone(),
            then: Box::new(then),
            bound: succinctly::jq::FuncDefBound::default(),
        });
    }
    // A collect hands its body the document (`[del(.[] | select(style == ""))]`), and so does a
    // `.` in front of the write (`. | del(...)`) or a read-only `as $x` binding whose variable is
    // unused in the body; the first stage of a pipe is resolved the same way.
    match strip_parens(expr) {
        Expr::Array(body) => resolve_metadata_write_targets_in(cursor, body, defs)
            .map(|body| Expr::Array(Box::new(body))),
        Expr::As { expr, var, body }
            if !holds_write(expr)
                && !jq::walk::any_subexpr(body, &mut |e| matches!(e, Expr::Var(v) if v == var)) =>
        {
            resolve_metadata_write_targets_in(cursor, body, defs).map(|body| Expr::As {
                expr: expr.clone(),
                var: var.clone(),
                body: Box::new(body),
            })
        }
        Expr::Pipe(stages) => match &stages[..] {
            [Expr::Identity, rest @ ..] if !rest.is_empty() => {
                resolve_metadata_write_targets_in(cursor, &Expr::pipe(rest.to_vec()), defs)
                    .map(|rest| Expr::Pipe(vec![Expr::Identity, rest].into()))
            }
            _ => {
                if let Some(resolved) = resolve_del_after_writes(cursor, stages, defs) {
                    return Some(resolved);
                }
                let first = stages.first()?;
                let first = resolve_metadata_write_targets_in(cursor, first, defs)?;
                let mut stages: Vec<Expr> = stages.iter().cloned().collect();
                stages[0] = first;
                Some(Expr::Pipe(stages.into()))
            }
        },
        write => {
            // `.x |= del(Q)` is `del(.x | Q)` in yq, and the flat write is one the cursor answers
            // (#8103).
            if let Some(resolved) = flatten_update_write(write)
                .and_then(|flat| resolve_flat_update(cursor, &flat, defs))
            {
                return Some(resolved);
            }
            if let Some(resolved) = resolve_update_map_metadata(cursor, write) {
                return Some(resolved);
            }
            let deleting = is_del(write);
            let is_meta_assign = matches!(strip_parens(write), Expr::MetaAssign { .. });
            retarget_write(write, &mut |target| {
                cursor_metadata_target(cursor, target, defs, deleting, is_meta_assign, None)
            })
        }
    }
}

/// Resolve a yq `ireduce` fold used as a write/`del()` target to plain document path(s) up front
/// (#8057), so every presentation, anchor/comment, `= null`, `parent`, multi-doc, and `-i` pass
/// sees an ordinary path write.
///
/// Only folds whose provenance stays on genuine document nodes are rewritten (never arithmetic,
/// literals, or constructed values). Errors, `break`/`halt`, side effects, and `def` calls are
/// left untouched so `#8036` error ordering and control flow stay identical.
fn resolve_fold_write_targets<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    if !jq::walk::any_subexpr(expr, &mut |e| matches!(e, Expr::Reduce { .. })) {
        return None;
    }
    resolve_fold_write_targets_in(cursor, expr)
}

#[cold]
#[inline(never)]
fn resolve_fold_write_targets_in<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    match strip_parens(expr) {
        Expr::Array(body) => {
            resolve_fold_write_targets_in(cursor, body).map(|body| Expr::Array(Box::new(body)))
        }
        Expr::As { expr, var, body }
            if !holds_write(expr)
                && !jq::walk::any_subexpr(body, &mut |e| matches!(e, Expr::Var(v) if v == var)) =>
        {
            resolve_fold_write_targets_in(cursor, body).map(|body| Expr::As {
                expr: expr.clone(),
                var: var.clone(),
                body: Box::new(body),
            })
        }
        Expr::Pipe(stages) => match &stages[..] {
            [Expr::Identity, rest @ ..] if !rest.is_empty() => {
                resolve_fold_write_targets_in(cursor, &Expr::pipe(rest.to_vec()))
                    .map(|rest| Expr::Pipe(vec![Expr::Identity, rest].into()))
            }
            _ => {
                let first = stages.first()?;
                let first = resolve_fold_write_targets_in(cursor, first)?;
                let mut stages: Vec<Expr> = stages.iter().cloned().collect();
                stages[0] = first;
                Some(Expr::Pipe(stages.into()))
            }
        },
        write => {
            let is_assign = matches!(strip_parens(write), Expr::Assign { .. });
            retarget_write(write, &mut |target| {
                resolve_fold_target(cursor, target, is_assign)
            })
        }
    }
}

/// Resolve a single write/`del()` target (or comma members) containing a document-node `ireduce`
/// fold to plain path navigation(s), or `empty` when the fold yields no document node (#8057).
#[cold]
#[inline(never)]
fn resolve_fold_target<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    target: &Expr,
    is_assign: bool,
) -> Option<Expr> {
    if let Expr::Comma(members) = strip_parens(target) {
        let mut changed = false;
        let members = members
            .iter()
            .map(|member| {
                let resolved = resolve_fold_target(cursor, member, is_assign);
                changed |= resolved.is_some();
                resolved.unwrap_or_else(|| member.clone())
            })
            .collect();
        return changed.then(|| Expr::Paren(Box::new(Expr::Comma(members))));
    }
    let fold = strip_parens(target);
    let Expr::Reduce {
        input,
        patterns,
        init,
        update,
    } = fold
    else {
        return None;
    };
    if (is_assign && !cursor.is_container())
        || condition_has_effect(target)
        || calls_a_def(target)
        || holds_write(target)
        || jq::walk::any_subexpr(target, &mut |e| {
            matches!(e, Expr::Break(_) | Expr::Label { .. } | Expr::Error(_))
        })
    {
        return None;
    }
    let resolved_init = if matches!(strip_parens(init), Expr::Reduce { .. }) {
        Some(resolve_fold_target(cursor, init, is_assign)?)
    } else {
        None
    };
    let effective_init = resolved_init.as_ref().unwrap_or(init);
    if !fold_returns_doc_node(input, patterns, effective_init, update, true, None, &[]) {
        return None;
    }
    let rewritten_fold = resolved_init.map(|init| Expr::Reduce {
        input: input.clone(),
        patterns: patterns.clone(),
        init: Box::new(init),
        update: update.clone(),
    });
    let probe_fold = rewritten_fold.as_ref().unwrap_or(fold);
    let probe = |ask: Builtin| -> Option<Vec<OwnedValue>> {
        let query = Expr::Pipe(vec![probe_fold.clone(), Expr::Builtin(ask)].into());
        let mut scratch = ErrorSink::silent();
        let results = evaluate_yaml_cursor_core(
            cursor,
            &query,
            &mut scratch,
            false,
            false,
            false,
            CoreRoute::inner(None),
        )
        .ok()?;
        (!scratch.hit()).then(|| results.into_iter().map(|(v, _)| v).collect())
    };
    let paths = probe(Builtin::PathNoArg)?;
    if paths.is_empty() {
        return Some(Expr::Builtin(Builtin::Empty));
    }
    let lines = probe(Builtin::Line)?;
    if paths.len() != lines.len() {
        return None; // patchcov: coverage tolerate-line reason="unreachable: a fold emits one line per path"
    }
    let mut matched = Vec::with_capacity(paths.len());
    for (path, line_val) in paths.iter().zip(lines.iter()) {
        let OwnedValue::Int(line) = *line_val else {
            return None; // patchcov: coverage tolerate-line reason="unreachable: Builtin::Line always emits an integer"
        };
        let nav = navigation_for(path)?;
        let at_root = matches!(nav, Expr::Identity);
        // A non-document node (e.g. `0` left behind over an empty source) reports path `[]` and
        // line `0`; only a real root node has line >= 1.
        if at_root && line == 0 {
            continue;
        }
        // In yq v4.53.3, `=` on a missing node created inside UPDATE leaves it `null` instead of
        // writing the RHS; conservatively decline rather than overwrite with the wrong value.
        if is_assign
            && line == 0
            && !at_root
            && !matches!(strip_parens(update), Expr::Identity | Expr::Var(_))
        {
            return None;
        }
        matched.push(nav);
    }
    Some(match matched.len() {
        0 => Expr::Builtin(Builtin::Empty),
        1 => matched.remove(0),
        _ => Expr::Paren(Box::new(Expr::Comma(matched))),
    })
}

type FoldTargetParts<'a> = (&'a Expr, &'a str, Vec<(&'a str, &'a Expr)>);

/// Extract `(source, loop_var, hoisted_reads)` from a single-variable `ireduce` pattern
/// (including the parser's `#6088` node-read tuple rewrite `(SRC) | [., [READ], ...]`).
fn fold_target_parts<'a>(
    input: &'a Expr,
    patterns: &'a [succinctly::jq::Pattern],
) -> Option<FoldTargetParts<'a>> {
    use succinctly::jq::Pattern;
    match (patterns, strip_parens(input)) {
        ([Pattern::Var(name)], _) if name != "_" && !name.starts_with("// ") => {
            Some((input, name.as_str(), Vec::new()))
        }
        ([Pattern::Array(vars)], Expr::Pipe(stages)) => {
            let [source, tuple] = &stages[..] else {
                return None; // patchcov: coverage tolerate-line reason="defensive: a #6088 tuple source is always a 2-stage pipe"
            };
            let (Pattern::Var(name), rest) = vars.split_first()? else {
                return None; // patchcov: coverage tolerate-line reason="defensive: a #6088 tuple pattern always begins with Pattern::Var"
            };
            if name == "_"
                || rest.is_empty()
                || !rest
                    .iter()
                    .all(|v| matches!(v, Pattern::Var(n) if n.contains('\u{1}')))
            {
                return None;
            }
            let Expr::Array(items) = strip_parens(tuple) else {
                return None; // patchcov: coverage tolerate-line reason="unreachable: #6088 tuple is always an array construction"
            };
            let Expr::Comma(items) = &**items else {
                return None; // patchcov: coverage tolerate-line reason="unreachable: #6088 tuple holds `.` and at least one read"
            };
            let reads = rest
                .iter()
                .zip(items.iter().skip(1))
                .filter_map(|(var, read)| match (var, read) {
                    (Pattern::Var(bound), Expr::Array(read)) => Some((bound.as_str(), &**read)),
                    _ => None, // patchcov: coverage tolerate-line reason="unreachable: each hoisted read is bound to a var as [READ]"
                })
                .collect();
            Some((source, name.as_str(), reads))
        }
        _ => None,
    }
}

/// Whether `expr` returns only nodes originating from the document (never arithmetic, literals, or
/// constructed values).
fn expr_returns_doc_node(
    expr: &Expr,
    allow_dot: bool,
    var: Option<&str>,
    hoisted: &[&str],
) -> bool {
    match strip_parens(expr) {
        Expr::Optional(inner) => expr_returns_doc_node(inner, allow_dot, var, hoisted),
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::Builtin(
            Builtin::Select(_) | Builtin::Empty | Builtin::Parent | Builtin::ParentN(_),
        ) => allow_dot,
        Expr::Var(name) => var.is_some_and(|v| v == name),
        Expr::Pipe(stages) => match &stages[..] {
            [Expr::Var(bound), Expr::Iterate, rest @ ..] if hoisted.contains(&bound.as_str()) => {
                rest.iter()
                    .all(|s| expr_returns_doc_node(s, true, var, hoisted))
            }
            [first, rest @ ..] => {
                expr_returns_doc_node(first, allow_dot, var, hoisted)
                    && rest
                        .iter()
                        .all(|s| expr_returns_doc_node(s, true, var, hoisted))
            }
            [] => false, // patchcov: coverage tolerate-line reason="unreachable: Expr::Pipe is never empty"
        },
        Expr::Comma(items) => {
            !items.is_empty()
                && items
                    .iter()
                    .all(|i| expr_returns_doc_node(i, allow_dot, var, hoisted))
        }
        _ => false,
    }
}

/// Whether `input as $var ireduce (init; update)` returns only genuine document nodes.
fn fold_returns_doc_node(
    input: &Expr,
    patterns: &[succinctly::jq::Pattern],
    init: &Expr,
    update: &Expr,
    allow_dot: bool,
    outer_var: Option<&str>,
    outer_hoisted: &[&str],
) -> bool {
    let Some((source, var, reads)) = fold_target_parts(input, patterns) else {
        return false;
    };
    let src_is_node = expr_returns_doc_node(source, allow_dot, outer_var, outer_hoisted);
    let init_is_node = expr_returns_doc_node(init, allow_dot, outer_var, outer_hoisted);
    let inner_var = src_is_node.then_some(var);
    let hoisted: Vec<&str> = reads
        .into_iter()
        .filter_map(|(bound, read)| {
            (src_is_node && expr_returns_doc_node(read, true, outer_var, outer_hoisted))
                .then_some(bound)
        })
        .collect();
    // On a non-node INIT (e.g. `0`), require a guaranteed path-empty literal/`empty` so an empty
    // source can never expose a constructed node's non-empty path (e.g. `{"a": 1} | .a`).
    let init_path_empty = matches!(
        strip_parens(init),
        Expr::Literal(_) | Expr::Builtin(Builtin::Empty)
    );
    (src_is_node && init_path_empty && expr_returns_doc_node(update, false, Some(var), &hoisted))
        || (init_is_node && expr_returns_doc_node(update, true, inner_var, &hoisted))
}

/// `stages` with the `del(Q)` that follows writes to other keys resolved on the document
/// (`.z = 1 | del(.x[] | select(style == ""))`, #9297): those writes leave every node `Q` can
/// reach as it was parsed, so it selects the same ones before them as after.
///
/// `None`, to run as written, unless each write before the `del` and `Q` itself start at keys of
/// their own, `Q` does not climb with `parent`, and every node it passes is there. So too on a
/// document with an alias or a merge key, through which a write reaches other keys.
fn resolve_del_after_writes<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    stages: &[Expr],
    defs: &[&Expr],
) -> Option<Expr> {
    // The first `del` that selects by metadata; a plain one before it is a write like any other.
    let by_metadata = |stage: &Expr| {
        written_target(stage)
            .is_some_and(|target| selects_by_node_metadata(&target) || selects_by_tag(&target))
    };
    let at = stages
        .iter()
        .position(|stage| is_del(stage) && by_metadata(stage))?;
    if at == 0 || cursor.index().has_aliases() || succinctly::yaml::may_hold_merge_keys(cursor) {
        return None;
    }
    let mut written = BTreeSet::new();
    for stage in &stages[..at] {
        // An earlier write that selects by metadata is resolved on its own, as the first stage.
        if by_metadata(stage) || may_write_elsewhere(stage) {
            return None;
        }
        written.extend(first_keys(&written_target(stage)?)?);
    }
    let target = written_target(&stages[at])?;
    let climbs = jq::walk::contains_builtin(&target, |b| {
        matches!(b, Builtin::Parent | Builtin::ParentN(_))
    });
    if climbs
        || first_keys(&target)?.iter().any(|key| written.contains(key))
        || !comma_alternatives(&[&target])?
            .iter()
            .all(|way| reaches_nodes(cursor, Vec::new(), way))
    {
        return None;
    }
    let del = resolve_metadata_write_targets_in(cursor, &stages[at], defs)?;
    // A selection the cursor refuses runs as written, as it did.
    if jq::walk::any_subexpr(&del, &mut |e| matches!(e, Expr::Error(_))) {
        return None;
    }
    let mut stages = stages.to_vec();
    // An `empty` left by a selection of nothing deletes nothing, and in a `del` it costs a copy
    // made before it its quoting.
    stages[at] = match without_empties(&written_target(&del)?) {
        Some(target) => retarget_write(&del, &mut |_| Some(target.clone()))?,
        None => Expr::Identity,
    };
    Some(Expr::Pipe(stages.into()))
}

/// Whether the write `stage` can reach past its own target: through `parent`, or through another
/// write, an `eval` or a `def` call inside it, which yq runs on the document's own nodes
/// (`(.z | parent | .x) += 1`, `.z = (.x.a style = "double")`).
fn may_write_elsewhere(stage: &Expr) -> bool {
    let mut writes = 0usize;
    jq::walk::any_subexpr(stage, &mut |e| match e {
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::MetaAssign { .. }
        | Expr::Builtin(Builtin::Del(_)) => {
            writes += 1;
            writes > 1
        }
        Expr::Builtin(Builtin::Parent | Builtin::ParentN(_) | Builtin::EvalExpr(..))
        | Expr::FuncCall { .. }
        | Expr::DefCall { .. } => true,
        _ => false,
    })
}

/// `target` without its `empty` alternatives; `None` where nothing is left.
fn without_empties(target: &Expr) -> Option<Expr> {
    match strip_parens(target) {
        Expr::Builtin(Builtin::Empty) => None,
        Expr::Comma(members) => {
            let mut kept: Vec<Expr> = members.iter().filter_map(without_empties).collect();
            match kept.len() {
                0 => None,
                1 => kept.pop(),
                _ => Some(Expr::Paren(Box::new(Expr::Comma(kept)))),
            }
        }
        _ => Some(target.clone()),
    }
}

/// The left side of the write `stage`.
fn written_target(stage: &Expr) -> Option<Expr> {
    let mut target = None;
    retarget_write(stage, &mut |found| {
        target = Some(found.clone());
        Some(Expr::Identity)
    })?;
    target
}

/// The key each way through `target` starts at, or `None` where one starts anywhere else.
fn first_keys(target: &Expr) -> Option<BTreeSet<String>> {
    comma_alternatives(&[target])?
        .iter()
        .map(|way| match strip_optional(way.first()?) {
            Expr::Field(key) => Some(key.clone()),
            _ => None,
        })
        .collect()
}

/// A write `W` under `PATH |= W`, which yq runs as one write on the nodes `PATH | Q` (#8103).
struct FlatUpdate {
    /// The navigation to the nodes `W` runs on: `PATH`, or `PATH | P` for `PATH |= (P |= W)`.
    updated: Expr,
    /// `W`.
    inner: Expr,
    /// `Q`, the target of `W`.
    target: Expr,
}

/// `flat` as the flat write, `del(PATH | Q)` for `PATH |= del(Q)`, resolved on the cursor; `None`
/// where the cursor would not run it as yq runs the nested write, which then runs as written:
///
/// - on a document with a merge key, where the `path` of a selected merged member has no prefix,
///   and for `|=` and the compound operators on one with an alias;
/// - where one updated node holds another, or a `del` would reach one list item from two of them;
/// - where the target reaches a missing node or iterates a null, which yq's traversal creates and
///   the flat write does not;
/// - where no updated node is there to select on.
///
/// `|=` also creates an updated node that is null or missing, so where some are and others are
/// not, the flat write covers the others and `W` then runs as written over those alone, which
/// hold nothing for it to select wrongly.
fn resolve_flat_update<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    flat: &FlatUpdate,
    defs: &[&Expr],
) -> Option<Expr> {
    // An update reads each node it writes, and reads an alias there through to its anchor.
    let updates = !matches!(
        &flat.inner,
        Expr::Builtin(Builtin::Del(_)) | Expr::Assign { .. }
    );
    if succinctly::yaml::may_hold_merge_keys(cursor) || (updates && cursor.index().has_aliases()) {
        return None;
    }
    let answers = |prefix: &[&Expr], ask: Builtin| cursor_answers(cursor, prefix, ask);
    let by_tag = |op| {
        Expr::Builtin(Builtin::Select(Box::new(Expr::Compare {
            op,
            left: Box::new(Expr::Builtin(Builtin::Tag)),
            right: Box::new(Expr::Literal(Literal::String("!!null".into()))),
        })))
    };
    let tags = answers(&[&flat.updated], Builtin::Tag)?;
    let nulls = tags.iter().filter(|tag| is_null(tag)).count();
    if nulls == tags.len() {
        return None;
    }
    // `(.l, .l[]) |= W` runs `W` inside `.l` on what it left of `.l`.
    if comma_alternatives(&[&flat.updated])?.len() > 1
        && holds_one_another(&answers(&[&flat.updated], Builtin::PathNoArg)?)
    {
        return None;
    }
    let held = by_tag(jq::CompareOp::Ne);
    // Whether every node the ways through `Q` pass is there, from the updated nodes that are.
    let reaches = comma_alternatives(&[&flat.updated])?.iter().all(|way| {
        let updated = way.iter().enumerate().all(|(at, stage)| {
            !matches!(strip_optional(stage), Expr::Iterate) || iterates_no_null(cursor, &way[..at])
        });
        updated
            && comma_alternatives(&[&flat.target]).is_some_and(|below| {
                below.iter().all(|below| {
                    let mut from = way.clone();
                    from.push(&held);
                    reaches_nodes(cursor, from, below)
                })
            })
    });
    if !reaches {
        return None;
    }
    // yq selects again on each visit, so a list visited twice (`(.x, .x)`, or an anchor and its
    // alias) has lost what the first visit deleted; the flat write selects on both visits first
    // and deletes the same index twice, taking an item yq keeps.
    if tags.len() - nulls > 1 && matches!(&flat.inner, Expr::Builtin(Builtin::Del(_))) {
        let selected = [&flat.updated, &held, &flat.target];
        if selects_an_item_twice(
            &answers(&selected, Builtin::PathNoArg)?,
            &answers(&selected, Builtin::Line)?,
            &answers(&selected, Builtin::Column)?,
        ) {
            return None;
        }
    }
    let mut over = vec![flat.updated.clone()];
    if nulls > 0 {
        over.push(held.clone());
    }
    let write = retarget_write(&flat.inner, &mut |target| {
        let mut stages = over.clone();
        stages.push(target.clone());
        Some(Expr::pipe(stages))
    })?;
    let resolved = resolve_metadata_write_targets_in(cursor, &write, defs)?;
    if nulls == 0 {
        return Some(resolved);
    }
    // The null nodes by their paths, so the write does not iterate the others again; a missing
    // one has no path, and is found by the selection instead.
    let select_null = Expr::pipe(vec![flat.updated.clone(), by_tag(jq::CompareOp::Eq)]);
    let paths = answers(&[&select_null], Builtin::PathNoArg)?;
    let literal: Option<Vec<Expr>> = paths
        .iter()
        .map(|at| match navigation_for(at)? {
            Expr::Identity => None,
            step => Some(step),
        })
        .collect();
    let nulls = match literal {
        Some(mut steps) if steps.len() == 1 => steps.remove(0),
        Some(steps) => Expr::Paren(Box::new(Expr::Comma(steps))),
        None => select_null,
    };
    let created = Expr::Update {
        path: Box::new(nulls),
        filter: Box::new(flat.inner.clone()),
    };
    Some(Expr::Pipe(vec![resolved, created].into()))
}

/// Whether one of the nodes at `paths` is inside another; a node listed twice is not.
fn holds_one_another(paths: &[OwnedValue]) -> bool {
    let keys: BTreeSet<Vec<Result<i64, &str>>> = paths
        .iter()
        .filter_map(|path| {
            let OwnedValue::Array(steps) = path else {
                return None;
            };
            Some(
                steps
                    .iter()
                    .map(|step| match step {
                        OwnedValue::Int(idx) => Ok(*idx),
                        OwnedValue::String(key) => Err(&**key),
                        _ => Err(""),
                    })
                    .collect(),
            )
        })
        .collect();
    keys.iter()
        .any(|key| (0..key.len()).any(|len| keys.contains(&key[..len])))
}

/// Whether two of the selected nodes are one list item: the same position in the document, which
/// is the anchor's for an item reached through an alias.
fn selects_an_item_twice(
    paths: &[OwnedValue],
    lines: &[OwnedValue],
    columns: &[OwnedValue],
) -> bool {
    let mut seen = BTreeSet::new();
    paths
        .iter()
        .zip(lines.iter().zip(columns))
        .filter(|(path, _)| {
            matches!(path, OwnedValue::Array(steps) if matches!(steps.last(), Some(OwnedValue::Int(_))))
        })
        .any(|(_, at)| match at {
            (OwnedValue::Int(line), OwnedValue::Int(column)) => !seen.insert((*line, *column)),
            _ => true,
        })
}

/// What `prefix | ask` answers on the document.
fn cursor_answers<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    prefix: &[&Expr],
    ask: Builtin,
) -> Option<Vec<OwnedValue>> {
    let stages = prefix
        .iter()
        .map(|stage| (*stage).clone())
        .chain([Expr::Builtin(ask)])
        .collect::<Vec<_>>();
    let mut scratch = ErrorSink::default();
    let results = evaluate_yaml_cursor_core(
        cursor,
        &Expr::Pipe(stages.into()),
        &mut scratch,
        false,
        false,
        false,
        CoreRoute::inner(None),
    )
    .ok()?;
    (!scratch.hit()).then(|| results.into_iter().map(|(value, _)| value).collect())
}

fn is_null(tag: &OwnedValue) -> bool {
    matches!(tag, OwnedValue::String(tag) if tag == "!!null")
}

/// Whether `.[]` after `prefix` iterates no null.
fn iterates_no_null<W: AsRef<[u64]> + Clone>(cursor: YamlCursor<'_, W>, prefix: &[&Expr]) -> bool {
    cursor_answers(cursor, prefix, Builtin::Tag).is_some_and(|tags| !tags.iter().any(is_null))
}

/// Whether a path names each key of the mappings the wildcard `stage` steps into after `prefix`.
/// Only strings and positive decimal integers are taken to be: the wildcard passes over `null`,
/// `True` and collection keys that yq writes under, and a path writes `0x1F` as `31` (#9330).
fn names_every_key<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    prefix: &[&Expr],
    stage: &Expr,
) -> bool {
    let stepped = jq::walk::without_yq_wildcard_keys(stage);
    let key = Expr::Builtin(Builtin::Key);
    let mut keys = prefix.to_vec();
    keys.extend([&*stepped, &key]);
    let tags = cursor_answers(cursor, &keys, Builtin::Tag);
    let texts = cursor_answers(cursor, &keys, Builtin::ToString);
    tags.zip(texts).is_some_and(|(tags, texts)| {
        tags.iter().zip(&texts).all(|pair| match pair {
            (OwnedValue::String(tag), _) if tag.as_str() == "!!str" => true,
            (OwnedValue::String(tag), OwnedValue::String(text)) if tag.as_str() == "!!int" => {
                !text.starts_with('0') && text.bytes().all(|byte| byte.is_ascii_digit())
            }
            _ => false,
        })
    })
}

/// Whether every node the steps of `way` pass after `from` is there: no missing key or index, and
/// no null iterated, which yq's traversal creates and a write by paths does not. A `way` that does
/// more than step and select answers `false`.
fn reaches_nodes<'e, W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    mut from: Vec<&'e Expr>,
    way: &[&'e Expr],
) -> bool {
    way.iter().all(|stage| match strip_optional(stage) {
        Expr::Identity | Expr::RecursiveDescent | Expr::Builtin(Builtin::Select(_)) => {
            from.push(stage);
            true
        }
        Expr::Iterate => {
            let ok = iterates_no_null(cursor, &from);
            from.push(stage);
            ok
        }
        Expr::Field(_) | Expr::Index { .. } => {
            from.push(stage);
            // A missing node is on no line.
            cursor_answers(cursor, &from, Builtin::Line)
                .is_some_and(|lines| !lines.iter().any(|line| matches!(line, OwnedValue::Int(0))))
        }
        _ => false,
    })
}

/// `stage` without its parentheses and `?`s.
fn strip_optional(stage: &Expr) -> &Expr {
    let mut stage = strip_parens(stage);
    while let Expr::Optional(inner) = stage {
        stage = strip_parens(inner);
    }
    stage
}

/// `write` where it is `PATH |= W` (`with(PATH; W)`) over a write `W` of its own: `del(Q)`,
/// `Q |= f`, or `Q = v` for a literal `v`, which reads the same from either side.
///
/// `None` where that is not the same write: a `PATH` that does more than step (a selection, `..`, a
/// slice), or a `Q` that can answer the node it starts at ([`may_yield_its_input`]), climbs with
/// `parent`, or does more than navigate and filter.
fn flatten_update_write(write: &Expr) -> Option<FlatUpdate> {
    let Expr::Update { path, filter } = strip_parens(write) else {
        return None;
    };
    let steps_only = is_pure_navigation(path)
        && !jq::walk::any_subexpr(path, &mut |e| {
            matches!(
                e,
                Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys | Expr::Slice { .. }
            )
        });
    if !steps_only {
        return None;
    }
    if let Some(nested) = flatten_update_write(filter) {
        return Some(FlatUpdate {
            updated: Expr::pipe(vec![(**path).clone(), nested.updated]),
            ..nested
        });
    }
    let inner = strip_parens(filter);
    let target = match inner {
        Expr::Builtin(Builtin::Del(target)) => target,
        Expr::Update { path, .. } => path,
        Expr::Assign { path, value }
        | Expr::CompoundAssign { path, value, .. }
        | Expr::AlternativeAssign { path, value }
            if is_plain_literal(value) =>
        {
            path
        }
        _ => return None,
    };
    let stays_below = navigates_and_filters_only(target)
        && !may_yield_its_input(target)
        && !jq::walk::contains_builtin(target, |b| {
            matches!(b, Builtin::Parent | Builtin::ParentN(_))
        });
    stays_below.then(|| FlatUpdate {
        updated: (**path).clone(),
        inner: inner.clone(),
        target: (**target).clone(),
    })
}

/// Whether `expr` builds its value from literals alone.
fn is_plain_literal(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Literal(_) => true,
        Expr::Array(inner) => match strip_parens(inner) {
            Expr::Comma(items) => items.iter().all(is_plain_literal),
            single => is_plain_literal(single),
        },
        _ => false,
    }
}

/// Extract `(updated, selection, transform, is_map)` from `PATH |= map/filter/[.[] | select(...)]` (#9297).
fn extract_update_map_metadata(write: &Expr) -> Option<(Expr, Expr, Option<Expr>, bool)> {
    let Expr::Update { path, filter } = strip_parens(write) else {
        return None;
    };
    if !is_pure_navigation(path)
        || jq::walk::any_subexpr(path, &mut |e| {
            matches!(
                e,
                Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys | Expr::Slice { .. }
            )
        })
    {
        return None;
    }
    if let Some((u, s, t, m)) = extract_update_map_metadata(filter) {
        return Some((Expr::pipe(vec![(**path).clone(), u]), s, t, m));
    }
    let mut stages = Vec::new();
    let arr = match strip_parens(filter) {
        Expr::Builtin(Builtin::Map(b)) => {
            flatten_plain_pipe(b, &mut stages);
            None
        }
        Expr::Builtin(Builtin::Filter(a)) => Some(a.as_ref()),
        a @ Expr::Array(_) => Some(a),
        _ => return None,
    };
    let is_map = arr.is_none();
    if let Some(Expr::Array(inner)) = arr.map(strip_parens) {
        flatten_plain_pipe(inner, &mut stages);
        if !matches!(stages.first().map(|s| strip_parens(s)), Some(Expr::Iterate)) {
            return None;
        }
        stages.remove(0);
    }
    let at = stages
        .iter()
        .take_while(|s| matches!(strip_parens(s), Expr::Builtin(Builtin::Select(_))))
        .count();
    if at == 0 {
        return None;
    }
    let selection = pipe_of(&stages[..at]);
    let transform = (at < stages.len()).then(|| pipe_of(&stages[at..]));
    let bad = |e: &Expr, allow_meta: bool| {
        use Builtin as B;
        (!allow_meta && (selects_by_node_metadata(e) || selects_by_tag(e)))
            || condition_has_effect(e)
            || jq::walk::any_subexpr(e, &mut |s| {
                matches!(
                    s,
                    Expr::Builtin(B::Parent | B::ParentN(_) | B::EvalExpr(..) | B::Load(..))
                        | Expr::FuncCall { .. }
                        | Expr::DefCall { .. }
                )
            })
    };
    (!bad(&selection, true)
        && !transform.as_ref().is_some_and(|t| bad(t, false))
        && (selects_by_node_metadata(&selection) || selects_by_tag(&selection)))
    .then(|| ((**path).clone(), selection, transform, is_map))
}

/// Resolve metadata-selecting `PATH |= map/filter/[.[] | select(...)]` on `cursor` (#9297).
#[cold]
#[inline(never)]
fn resolve_update_map_metadata<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    write: &Expr,
) -> Option<Expr> {
    fn comma_expr(mut items: Vec<Expr>) -> Expr {
        match items.len() {
            0 => Expr::Builtin(Builtin::Empty),
            1 => items.remove(0),
            _ => Expr::Comma(items),
        }
    }
    let (updated, selection, transform, is_map) = extract_update_map_metadata(write)?;
    let needs_cursor = selects_by_node_metadata(&selection)
        || (selects_by_tag(&selection)
            && (cursor.index().has_explicit_tags()
                || (!cursor.index().has_aliases()
                    && compares_a_timestamp_tag(&selection)
                    && holds_timestamp(cursor))));
    let shape = jq::yq_owned_document::current();
    let needs = jq::yq_condition_shape_needs(&selection);
    if !needs_cursor
        || (needs.spelled_bools && shape.spelled_bools)
        || (needs.spelled_nulls && shape.spelled_nulls)
        || (needs.aliases_or_merge_keys && shape.aliases_or_merge_keys)
        || succinctly::yaml::may_hold_merge_keys(cursor)
    {
        return None;
    }
    let paths = cursor_answers(cursor, &[&updated], Builtin::PathNoArg)?;
    let lines = cursor_answers(cursor, &[&updated], Builtin::Line)?;
    let values = {
        let mut scratch = ErrorSink::default();
        let results = evaluate_yaml_cursor_core(
            cursor,
            &updated,
            &mut scratch,
            false,
            false,
            false,
            CoreRoute::inner(None),
        )
        .ok()?;
        (!scratch.hit()).then(|| results.into_iter().map(|(v, _)| v).collect::<Vec<_>>())?
    };
    let mut seen = BTreeSet::new();
    let has_dup = paths.iter().any(|p| !seen.insert(p.to_json()));
    if !values
        .iter()
        .any(|v| matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_)))
        || lines.iter().any(|l| matches!(l, OwnedValue::Int(0)))
        || holds_one_another(&paths)
        || (has_dup && transform.is_some())
    {
        return None;
    }
    seen.clear();
    let mut out = Vec::new();
    for (path_val, val) in paths.iter().zip(&values) {
        if !seen.insert(path_val.to_json()) {
            continue;
        }
        let node_nav = navigation_for(path_val)?;
        let seq_len = match val {
            OwnedValue::Array(items) => Some(items.len() as i64),
            OwnedValue::Object(map) => {
                if is_map && map.is_empty() {
                    continue;
                }
                None
            }
            scalar => {
                if !is_map || scalar.is_null() {
                    out.push(Expr::Update {
                        path: Box::new(node_nav),
                        filter: Box::new(Expr::Array(Box::new(Expr::Builtin(Builtin::Empty)))),
                    });
                }
                continue;
            }
        };
        let selected = cursor_answers(
            cursor,
            &[&node_nav, &Expr::Iterate, &selection],
            Builtin::PathNoArg,
        )?;
        if let Some(len) = seq_len.filter(|_| transform.is_none() && !cursor.index().has_aliases())
        {
            let kept: BTreeSet<i64> = selected
                .iter()
                .map(|s| s.as_array()?.last()?.as_i64())
                .collect::<Option<_>>()?;
            let dropped: Vec<Expr> = (0..len)
                .filter(|i| !kept.contains(i))
                .map(|i| match &node_nav {
                    Expr::Identity => Expr::index(i),
                    nav => Expr::pipe(vec![nav.clone(), Expr::index(i)]),
                })
                .collect();
            if !dropped.is_empty() {
                out.push(Expr::Builtin(Builtin::Del(Box::new(comma_expr(dropped)))));
            }
        } else {
            let items: Vec<Expr> = selected
                .iter()
                .map(|sel| {
                    let step = navigation_for(&OwnedValue::Array(
                        vec![sel.as_array()?.last()?.clone()].into(),
                    ))?;
                    Some(match &transform {
                        Some(t) => Expr::pipe(vec![step, t.clone()]),
                        None => step,
                    })
                })
                .collect::<Option<_>>()?;
            out.push(Expr::Update {
                path: Box::new(node_nav),
                filter: Box::new(Expr::Array(Box::new(comma_expr(items)))),
            });
        }
    }
    Some(if out.is_empty() {
        Expr::Identity
    } else {
        Expr::pipe(out)
    })
}

/// One write target that selects nodes by node metadata, resolved on the cursor (#5479, #8020,
/// #8037): `None` when it selects by none, which runs as written.
///
/// The target is split into its navigation and a tail of node readers (`line`, `kind`, `tag`,
/// `path`, the comment readers, ..., and `key`). The navigation is resolved to the path of each
/// node it selects, and each becomes that path with the tail after it (`.b | line`, or the tail
/// alone at the root), which the evaluator then takes as yq does: a reader's answer keeps the slot
/// of the node it read for a `del()` and is a fresh node for a write, and `key` renames.
///
/// A `path` names a document node only for an output that is one: a fresh node has a path too --
/// `[]` for a literal or a reader's answer at the root, the path of the node it was copied from for
/// a constructor (`{"a": 1} | .a` answers `["a"]`) -- and rewriting that into navigation wrote or
/// deleted a document node yq never touches (`del(.a, line)` deleted the document, `(.b |
/// select(kind == "map") | {"a": 1} | .a) = 9` set the top-level `a`). So only a navigation that
/// navigates and filters is resolved. Any other one refuses rather than running as written: the
/// owned value answers every metadata reader's default, so its `select` would keep nodes yq
/// leaves. So does a `..` below a step down on a document with aliases, as yq's `..` stops at an
/// alias and the owned walk would reach the anchor through it.
///
/// A target whose paths cannot be resolved (an error, or a key that is not a string or an
/// integer) refuses too: run as written, its selection would keep nodes yq leaves.
///
/// A key that is not there has no node, and so an empty `path`, which as a target is the root:
/// `(select(line == 1) | .hit) = 1` replaced the document with `1` (#8621). Where there is such an
/// answer, the document is asked for the navigation as far as its last selection and the keys and
/// indexes after it are appended. Where that cannot be done, a `del()` skips the missing answers and
/// a write refuses; over merge keys both refuse.
///
/// `defs` are the definitions the write is below, outermost first: the query runs inside them.
fn cursor_metadata_target<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    target: &Expr,
    defs: &[&Expr],
    deleting: bool,
    is_meta_assign: bool,
    comma: Option<&Expr>,
) -> Option<Expr> {
    fn flatten<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match strip_parens(expr) {
            Expr::Pipe(stages) => stages.iter().for_each(|stage| flatten(stage, out)),
            other => out.push(other),
        }
    }
    // A comma is resolved member by member, so a member that selects by metadata is resolved on
    // the cursor while a reader or a literal beside it is left to the evaluator, which applies
    // yq's rule to it: `del(1, (.. | select(style == "x")))` keeps the document.
    if let Expr::Comma(members) = strip_parens(target) {
        let mut changed = false;
        let members = members
            .iter()
            .map(|member| {
                let resolved = cursor_metadata_target(
                    cursor,
                    member,
                    defs,
                    deleting,
                    is_meta_assign,
                    comma.or(Some(target)),
                );
                changed |= resolved.is_some();
                resolved.unwrap_or_else(|| member.clone())
            })
            .collect();
        return changed.then(|| Expr::Paren(Box::new(Expr::Comma(members))));
    }
    let mut stages = Vec::new();
    flatten(target, &mut stages);
    let is_reader = |stage: &Expr| match strip_parens(stage) {
        Expr::Builtin(b) => {
            is_node_metadata_slot(b)
                || matches!(
                    b,
                    Builtin::Tag | Builtin::PathNoArg | Builtin::IsKey | Builtin::Key
                )
        }
        _ => false,
    };
    let explicit_tags = cursor.index().has_explicit_tags();
    // A value derived from a node keeps that node's slot (or detaches cleanly) as a `del()`
    // target in yq (#4476): `tostring`, `length`, `tojson`, `type`, `not`, formats, arithmetic,
    // comparisons, boolean ops, `map`/`filter`, and pure deriving builtins.
    let has_unowned_subexpr = |expr: &Expr| {
        jq::walk::any_subexpr(expr, &mut |sub| match sub {
            Expr::FuncCall { .. }
            | Expr::DefCall { .. }
            | Expr::Builtin(Builtin::EvalExpr(..) | Builtin::Load(..)) => true,
            Expr::Builtin(Builtin::Tag | Builtin::Type) => explicit_tags,
            _ => false,
        })
    };
    let is_deriving = |stage: &Expr| {
        let unwrapped = strip_parens(stage);
        if matches!(
            unwrapped,
            Expr::Builtin(Builtin::ToString | Builtin::Length | Builtin::ToJson | Builtin::Type)
                | Expr::Not
                | Expr::Format(_)
        ) {
            return true;
        }
        deleting
            && !selects_by_node_metadata(unwrapped)
            && !jq::walk::uses_cursor_metadata_builtins(unwrapped)
            && !has_unowned_subexpr(unwrapped)
            && matches!(
                unwrapped,
                Expr::Arithmetic { .. }
                    | Expr::Compare { .. }
                    | Expr::Negate(_)
                    | Expr::And(..)
                    | Expr::Or(..)
                    | Expr::Builtin(
                        Builtin::Map(_)
                            | Builtin::Filter(_)
                            | Builtin::Upcase
                            | Builtin::Downcase
                            | Builtin::Trim
                            | Builtin::ToNumber
                            | Builtin::Sort
                            | Builtin::SortBy(_)
                            | Builtin::Reverse
                            | Builtin::Unique
                            | Builtin::UniqueBy(_)
                            | Builtin::ToEntries
                            | Builtin::FromEntries
                            | Builtin::FromJson
                            | Builtin::FromYaml
                            | Builtin::Any
                            | Builtin::All
                            | Builtin::AnyC(..)
                            | Builtin::AllC(..)
                            | Builtin::ToUnix
                            | Builtin::Shuffle
                            | Builtin::TextCodec(_)
                            | Builtin::Split(_)
                            | Builtin::Join(_)
                            | Builtin::Has(_)
                            | Builtin::Contains(_)
                            | Builtin::Test(_)
                            | Builtin::TestFlags(..)
                            | Builtin::Match(_)
                            | Builtin::MatchFlags(..)
                            | Builtin::Capture(_)
                            | Builtin::CaptureFlags(..)
                            | Builtin::Sub(..)
                            | Builtin::SubFlags(..)
                            | Builtin::Pick(_)
                            | Builtin::Omit(_)
                            | Builtin::GroupBy(_)
                            | Builtin::Keys
                            | Builtin::KeysUnsorted
                            | Builtin::WithEntries(_)
                    )
            )
    };
    let opens_tail = |stage: &Expr| is_reader(stage) || is_deriving(stage);
    // The tail starts at a reader or a deriving stage and holds those and the `select`s that test
    // their answer without reading metadata (`line | select(. > 1)`), which keep its fresh node.
    let in_tail = |stage: &Expr| {
        opens_tail(stage)
            || matches!(strip_parens(stage), Expr::Builtin(Builtin::Select(cond))
                if !selects_by_node_metadata(cond) && !jq::walk::uses_cursor_metadata_builtins(cond))
    };
    let mut split = stages
        .iter()
        .rposition(|stage| !in_tail(stage))
        .map_or(0, |at| at + 1);
    while split < stages.len() && !opens_tail(stages[split]) {
        split += 1;
    }
    let (navigation, tail) = stages.split_at(split);
    if navigation.is_empty() {
        return None;
    }
    // A selection the owned value cannot run exactly: one that reads node metadata
    // (`select(style == "")`, `tag`/`type` by `selects_by_tag`'s rule), or one that can read it
    // through `eval(..)` or a `def` call. A reader that only answers a node -- a stage of its own, or a member of a comma or a
    // `first(..)` of navigation and readers (`first(.a, line)`, `.b | (style, .)`) -- selects
    // nothing, and the evaluator takes its fresh node as yq does. A condition with an effect of its
    // own (`input`, `debug`, `halt`) is not run twice: the target runs as written.
    let mut effectful = false;
    // `eval(..)` runs its program detached from the document, so even the cursor answers
    // `eval("style")` with `""`: a target whose selection holds one refuses.
    let mut inexact = false;
    let shape = jq::yq_owned_document::current();
    let has_merge_keys = succinctly::yaml::may_hold_merge_keys(cursor);
    // Asked once, and only by a target that compares with a tag a timestamp changes. An alias or a
    // merge key keeps the owned route: the cursor reads through them.
    let mut timestamps = None;
    let mut reads_timestamp = |stage: &Expr| {
        compares_a_timestamp_tag(stage)
            && !has_merge_keys
            && !cursor.index().has_aliases()
            && *timestamps.get_or_insert_with(|| holds_timestamp(cursor))
    };
    // Owned `bind_select_alias` resolves `tag` and `type` on untouched alias nodes directly
    // without merge keys or a reader tail (#8718), so only merge-key documents or reader-tailed
    // targets still need the cursor `alias_tag` route (#8480).
    let aliases = deleting && cursor.index().has_aliases() && (has_merge_keys || !tail.is_empty());
    let mut alias_tag = false;
    let mut filters = false;
    // Whether something other than a timestamp tag asks for the cursor.
    let mut more_than_a_timestamp = false;
    let mut non_kind_meta = false;
    let mut non_alias_inexact = false;
    for stage in navigation {
        if answers_without_selecting(stage, &is_reader) {
            continue;
        }
        // #9270: a wildcard key's own `select`s test key names, not nodes.
        let stage = &*jq::walk::without_yq_wildcard_keys(stage);
        let beyond_values = jq::walk::any_subexpr(stage, &mut |e| match e {
            Expr::Builtin(Builtin::Select(cond)) | Expr::If { cond, .. } => {
                effectful |=
                    condition_has_effect(cond) || (calls_a_def(cond) && defs_have_effect(defs));
                // Beyond the direct metadata reads (`selects_by_node_metadata`, and `tag`/`type`
                // by `selects_by_tag`'s rule, #6895), a condition can read metadata the owned value
                // does not hold through `eval(..)` or a call of a `def`; `eval` runs detached from
                // the document even on the cursor, so a target with one refuses.
                let detached = jq::walk::contains_builtin(cond, |b| {
                    matches!(b, Builtin::EvalExpr(..) | Builtin::Load(..))
                });
                // The cursor reads a scalar's value and through an alias as the owned value does,
                // so a condition that yq answers from the text or the alias node itself
                // (`. == true` on `True`, `has("p")` on `*x`) is not resolved there either.
                let needs = jq::yq_condition_shape_needs(cond);
                let spelled_diff = (needs.spelled_bools && shape.spelled_bools)
                    || (needs.spelled_nulls && shape.spelled_nulls);
                let alias_or_merge_diff =
                    needs.aliases_or_merge_keys && shape.aliases_or_merge_keys;
                inexact |= detached || spelled_diff || alias_or_merge_diff;
                // Owned evaluation with `alias_identity` active (`bind_select_alias`) resolves
                // `kind`, `tag`, `type`, `has`, `length`, `not`, `==`, `!=` on alias nodes
                // without merge keys (#8718). Any other cause of `inexact` still refuses.
                let unhandled_alias_builtin = jq::walk::contains_builtin(cond, |b| {
                    matches!(
                        b,
                        Builtin::ToString
                            | Builtin::Keys
                            | Builtin::KeysUnsorted
                            | Builtin::Contains(_)
                            | Builtin::Test(_)
                            | Builtin::TestFlags(..)
                            | Builtin::Startswith(_)
                            | Builtin::Endswith(_)
                            | Builtin::AsciiDowncase
                            | Builtin::AsciiUpcase
                            | Builtin::Downcase
                            | Builtin::Upcase
                    )
                });
                if detached
                    || spelled_diff
                    || (alias_or_merge_diff && (has_merge_keys || unhandled_alias_builtin))
                {
                    non_alias_inexact = true;
                }
                alias_tag |= aliases
                    && jq::walk::any_subexpr(cond, &mut |e| {
                        matches!(e, Expr::Builtin(Builtin::Tag | Builtin::Type))
                    });
                detached
                    || jq::walk::any_subexpr(cond, &mut |e| {
                        matches!(e, Expr::FuncCall { .. } | Expr::DefCall { .. })
                    })
            }
            _ => false,
        });
        let stage_tag = selects_by_tag(stage) && (explicit_tags || reads_timestamp(stage));
        let stage_meta = selects_by_node_metadata(stage);
        more_than_a_timestamp |= beyond_values || stage_meta || (stage_tag && explicit_tags);
        if beyond_values || stage_meta || stage_tag {
            filters = true;
            let stage_non_kind_meta = beyond_values
                || stage_tag
                || jq::walk::uses_cursor_metadata_builtins(stage)
                || jq::walk::any_subexpr(stage, &mut |e| {
                    matches!(e, Expr::Builtin(Builtin::FileIndex | Builtin::Filename))
                });
            if stage_non_kind_meta {
                non_kind_meta = true;
            }
        }
    }
    if effectful {
        return None;
    }
    // #9330: what paths cannot write of a wildcard. One that matches nothing names its pattern as
    // a key, and a step after one can name a missing node; yq's traversal creates both. A `del()`
    // creates only under a bracket wildcard, which turns the `null` it indexes into a mapping. Nor
    // can every key a wildcard steps over be named by a path ([`names_every_key`]).
    let holds_wildcard =
        |stage: &Expr| jq::walk::any_subexpr(stage, &mut |e| e.is_yq_wildcard_key());
    let creates = !deleting
        || navigation
            .iter()
            .any(|stage| jq::walk::any_subexpr(stage, &mut |e| e.is_yq_bracket_wildcard_key()));
    let wildcard_unwritable = filters
        && navigation
            .iter()
            .position(|stage| holds_wildcard(stage))
            .is_some_and(|first| {
                (first..navigation.len()).any(|at| {
                    let stage = navigation[at];
                    (holds_wildcard(stage) && !names_every_key(cursor, &navigation[..at], stage))
                        || creates
                            && cursor_answers(cursor, &navigation[..=at], Builtin::Line).is_none_or(
                                |lines| lines.iter().any(|line| matches!(line, OwnedValue::Int(0))),
                            )
                })
            });
    // Where only a timestamp asks for the cursor, a target that passes a `null` or missing node
    // runs as written: yq's traversal creates it, as the owned route does and the paths do not.
    // So does an update that selects a node and its contents (`..`): once the outer one is
    // rewritten, the inner paths name something else.
    if filters && !more_than_a_timestamp {
        // #9330: a wildcard key steps into each member, as `.[]` does.
        let stepped: Vec<_> = navigation
            .iter()
            .map(|stage| jq::walk::without_yq_wildcard_keys(stage))
            .collect();
        let stepped: Vec<&Expr> = stepped.iter().map(|stage| &**stage).collect();
        let reaches = comma_alternatives(&stepped).is_some_and(|ways| {
            ways.iter()
                .all(|way| reaches_nodes(cursor, Vec::new(), way))
        });
        // Over the whole comma for a member of one: two members can name a node and its contents.
        let moves_paths = !deleting && !is_meta_assign && {
            let paths = match comma {
                Some(comma) if condition_has_effect(comma) => None,
                Some(comma) => cursor_answers(cursor, &[comma], Builtin::PathNoArg),
                None => cursor_answers(cursor, navigation, Builtin::PathNoArg),
            };
            paths.is_none_or(|paths| holds_one_another(&paths))
        };
        if !reaches || moves_paths || wildcard_unwritable {
            return None;
        }
    }
    // A navigation that starts at a fresh node (`1 | select(kind == "scalar")`, `line |
    // select(true)`) selects among nodes of its own, whose metadata the owned value answers as yq
    // does, and has no document node to resolve: it runs as written.
    let fresh_start = matches!(
        strip_parens(navigation[0]),
        Expr::Literal(_) | Expr::Array(_) | Expr::Object(_)
    ) || is_reader(navigation[0]);
    // A tail of readers or deriving stages after a `..` on a document with aliases: the evaluator
    // does not rewrite it to its navigation there, as the owned walk goes on through an alias where
    // yq's `..` stops, and the cursor's `..` stops as yq's does (`[.e | .. | path]` is `[["e"]]` in
    // both). Only pure navigation: a value condition (`has("p")`, `. == true`) is not answered as
    // yq does on such a document even on the cursor, which reads through an alias.
    let descends = navigation.iter().any(|stage| {
        jq::walk::any_subexpr(stage, &mut |e| {
            matches!(e, Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys)
        })
    });
    let tail_needs_cursor = !tail.is_empty()
        && descends
        && shape.aliases_or_merge_keys
        && navigation.iter().all(|stage| is_pure_navigation(stage));
    // Where only the alias-node tag asks for the cursor, a target it cannot resolve runs as
    // written, as it did before, instead of refusing.
    let only_alias_tag = !(filters || tail_needs_cursor);
    if (only_alias_tag && !alias_tag) || fresh_start {
        return None;
    }
    // When `kind` is the only metadata read on a non-meta-assign write/`del` over an alias-only
    // document (no merge keys), let the owned route run as written (#8718): `bind_select_alias` +
    // `builtin_kind` resolve `kind` together with `has`, `length`, `==`/`!=`, `not`, and truthiness
    // on alias nodes, whereas the cursor route reads through aliases for value comparisons.
    let owned_handles_alias_kind = !is_meta_assign
        && filters
        && !non_kind_meta
        && !tail_needs_cursor
        && tail.is_empty()
        && !has_merge_keys
        && !non_alias_inexact
        && cursor.index().has_aliases();
    if owned_handles_alias_kind {
        return None;
    }
    let navigation_expr = Expr::pipe(navigation.iter().map(|stage| (*stage).clone()).collect());
    let refusal = |why: &str| {
        (!only_alias_tag).then(|| {
            Expr::Error(Some(Box::new(Expr::Literal(Literal::String(
                format!("Invalid path expression: {why}").into(),
            )))))
        })
    };
    if inexact {
        return refusal(
            "this document holds what yq reads differently in that selection (an alias, a merge \
             key, a spelled true/false/null, or eval)",
        );
    }
    // Nor can a wildcard's members be written by path over merge keys, which it lists otherwise
    // than the paths name them (#9330).
    if !navigates_and_filters_only(&navigation_expr)
        || wildcard_unwritable
        || (has_merge_keys && navigation.iter().any(|stage| holds_wildcard(stage)))
    {
        return refusal("a target that selects by node metadata must navigate and filter only");
    }
    // The `path` of each output of `stages`, as the literal navigation to it. A selection the cursor
    // cannot finish (`select(style == "" or (. - 1) > 0)` over a string, an error in yq too) is not
    // run as written instead: the owned value would answer its metadata reads with their defaults
    // and keep nodes yq leaves, which a write then overwrites.
    let paths_of = |stages: &[&Expr]| -> Option<Vec<Expr>> {
        let mut selection: Vec<Expr> = stages.iter().map(|stage| (*stage).clone()).collect();
        // One flat pipe for a wildcard: `path` after a nested one names the wrong nodes (#9336).
        if !stages
            .iter()
            .any(|stage| jq::walk::any_subexpr(stage, &mut |e| e.is_yq_wildcard_key()))
        {
            selection = vec![Expr::pipe(selection)];
        }
        selection.push(Expr::Builtin(Builtin::PathNoArg));
        let query = Expr::Pipe(selection.into());
        // Inside the definitions the write is below, each a copy of its `def` around the query.
        let query = defs.iter().rev().fold(query, |query, def| {
            let mut def = (*def).clone();
            if let Expr::FuncDef { then, bound, .. } = &mut def {
                **then = query;
                *bound = succinctly::jq::FuncDefBound::default();
            } // patchcov: coverage tolerate-line reason="unreachable: resolve_metadata_write_targets_in pushes only FuncDef nodes into defs"
            def
        });
        let mut scratch = ErrorSink::default();
        let results = evaluate_yaml_cursor_core(
            cursor,
            &query,
            &mut scratch,
            false,
            false,
            false,
            CoreRoute::inner(None),
        )
        .ok()?;
        if scratch.hit() {
            return None;
        }
        results
            .iter()
            .map(|(path, _)| navigation_for(path))
            .collect()
    };
    let unresolved = "the selection could not be resolved on the document";
    let Some(mut results) = paths_of(navigation) else {
        return refusal(unresolved);
    };
    // A key that is not there has no node, and so an empty `path`, which as a target is the root
    // (#8621). Whether an empty path among `found`, the paths of `stages`, is such a missing node:
    // one from stages that step down is. A comma can mix those with stages that answer the root
    // (`(., .x)`), so the ways through the commas that answer the root are asked on their own,
    // and any empty path past what they account for is a missing node.
    let has_missing = |stages: &[&Expr], found: &[Expr]| {
        let roots = |found: &[Expr]| {
            found
                .iter()
                .filter(|at| matches!(at, Expr::Identity))
                .count()
        };
        if roots(found) == 0 || stages_may_answer_root(stages) {
            return false;
        }
        comma_alternatives(stages).is_none_or(|ways| {
            let accounted: usize = ways
                .iter()
                .filter(|way| stages_may_answer_root(way))
                .map(|way| paths_of(way).map_or(0, |found| roots(&found)))
                .sum();
            roots(found) > accounted
        })
    };
    let mut appended: &[&Expr] = &[];
    if has_missing(navigation, &results) {
        // Ask for the paths of the selection alone, and append the keys and indexes after the
        // last selection as written. `None` where those paths are not known.
        let split = navigation
            .iter()
            .rposition(|stage| !is_key_or_index(stage))
            .map_or(0, |at| at + 1);
        let (selection, plain_steps) = navigation.split_at(split);
        // `..` and `.[]` report a wrong path for the value of a merge key.
        let over_merge_keys = selection.iter().any(|stage| {
            jq::walk::any_subexpr(stage, &mut |e| {
                matches!(
                    e,
                    Expr::Iterate | Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys
                )
            })
        }) && succinctly::yaml::may_hold_merge_keys(cursor);
        let selected = (filters && !plain_steps.is_empty() && !over_merge_keys)
            .then(|| paths_of(selection))
            .flatten()
            .filter(|selected| !has_missing(selection, selected));
        match selected {
            Some(selected) => {
                results = selected;
                appended = plain_steps;
            }
            None if deleting && !over_merge_keys => {
                results.retain(|at| !matches!(at, Expr::Identity));
            }
            None => return refusal("a target that selects a missing node by node metadata"),
        }
    }
    let mut matched = Vec::with_capacity(results.len());
    for at in results {
        let at_root = matches!(at, Expr::Identity) && appended.is_empty();
        // The root has no key, and a reader's answer at the root has none either: a tail with
        // `key` answers nothing there.
        if at_root
            && tail
                .iter()
                .any(|stage| matches!(strip_parens(stage), Expr::Builtin(Builtin::Key)))
        {
            continue;
        }
        let mut member: Vec<Expr> = Vec::with_capacity(appended.len() + tail.len() + 1);
        if !matches!(at, Expr::Identity) || (at_root && tail.is_empty()) {
            member.push(at);
        }
        member.extend(appended.iter().map(|stage| (*stage).clone()));
        member.extend(tail.iter().map(|stage| (*stage).clone()));
        matched.push(Expr::pipe(member));
    }
    if matched.is_empty()
        && !deleting
        && empty_target_vivifies_without_existing_nodes(cursor, navigation)
    {
        return None;
    }
    Some(match matched.len() {
        // Nothing selected: `empty` with the tail kept, so a key rename stays spelled `PATH | key`.
        0 => Expr::pipe(
            core::iter::once(Expr::Builtin(Builtin::Empty))
                .chain(tail.iter().map(|stage| (*stage).clone()))
                .collect(),
        ),
        1 => matched.remove(0),
        _ => Expr::Paren(Box::new(Expr::Comma(matched))),
    })
}

/// Whether an empty metadata write target passes a missing/null node without reaching existing
/// nodes before its first selection (`(.y[] | select(style == "double")) = "Z"`, #9297).
fn empty_target_vivifies_without_existing_nodes<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    navigation: &[&Expr],
) -> bool {
    if comma_alternatives(navigation).is_some_and(|ways| {
        ways.iter()
            .all(|way| reaches_nodes(cursor, Vec::new(), way))
    }) {
        return false;
    }
    let before = navigation
        .iter()
        .position(|s| {
            jq::walk::any_subexpr(s, &mut |e| {
                matches!(e, Expr::Builtin(Builtin::Select(_)) | Expr::If { .. })
            })
        })
        .unwrap_or(navigation.len());
    before > 0
        && cursor_answers(cursor, &navigation[..before], Builtin::Line)
            .is_some_and(|ls| ls.iter().all(|l| matches!(l, OwnedValue::Int(0))))
}

/// Whether `stage` selects by re-indexable node metadata or tags (excluding stream/line metadata).
fn stage_needs_cursor_metadata(stage: &Expr) -> bool {
    let needs = |t: &Expr| {
        !tail_reads_stream_context(t)
            && ((selects_by_node_metadata(t) && jq::walk::uses_cursor_metadata_builtins(t))
                || selects_by_tag(t))
    };
    match strip_parens(stage) {
        Expr::As { expr, body, .. } if !holds_write(expr) => stage_needs_cursor_metadata(body),
        other => {
            written_target(other).is_some_and(|t| needs(&t))
                || flatten_update_write(other).is_some_and(|f| needs(&f.target))
                || extract_update_map_metadata(other).is_some_and(|(_, s, _, _)| needs(&s))
        }
    }
}

/// Split `PREFIX | STAGE | ...` where `STAGE` (index > 0) selects by re-indexable metadata (#9297).
fn split_staged_metadata_write(expr: &Expr) -> Option<(Expr, Expr)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let at = stages
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(i, s)| stage_needs_cursor_metadata(s).then_some(i))?;
    Some((pipe_of(&stages[..at]), pipe_of(&stages[at..])))
}

/// Whether `expr` contains a `map(...)` whose body holds a non-`KeyName` metadata write (#7069).
fn has_map_meta_assign(expr: &Expr) -> bool {
    jq::walk::any_subexpr_outside_omit_keys(
        expr,
        &mut |e| matches!(e, Expr::Builtin(Builtin::Map(body)) if count_meta_assigns(body) > 0),
    )
}

#[derive(Clone, Copy)]
enum MapMetaTarget<'a> {
    Direct(&'a Expr),
    Update { path: &'a Expr, body: &'a Expr },
}

fn meta_failed(sink: &ErrorSink, start: usize) -> bool {
    sink.report_count() != start || sink.halted().is_some()
}

fn non_update_meta_rhs(expr: &Expr) -> Option<&Expr> {
    match strip_parens(expr) {
        Expr::MetaAssign {
            slot,
            value,
            is_update: false,
            ..
        } if *slot != MetaSlot::KeyName => Some(value),
        _ => None,
    }
}

fn is_pinnable_meta_assign(expr: &Expr) -> bool {
    non_update_meta_rhs(expr).is_some_and(|v| !is_plain_literal(v) && !reads_node_context(v))
}

const MAP_META_INNER_FLAGS: AliasEvalFlags = AliasEvalFlags {
    need_comments: true,
    strip_style: false,
    sort_keys: false,
};

/// Run `map(BODY)` or `PATH |= map(BODY)` with metadata writes (#7069).
#[cold]
#[inline(never)]
fn evaluate_map_meta_assign<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    if !has_map_meta_assign(expr) {
        return Ok(None);
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let Some(idx) = stages.iter().position(|s| has_map_meta_assign(s)) else {
        return Ok(None); // patchcov: coverage tolerate-line reason="unreachable: `has_map_meta_assign` matched a descendant of `expr`"
    };
    let (target, body) = match strip_parens(stages[idx]) {
        Expr::Builtin(Builtin::Map(body)) => (MapMetaTarget::Direct(body), body),
        Expr::Update { path, filter } => {
            let Expr::Builtin(Builtin::Map(body)) = strip_parens(filter) else {
                return Ok(None);
            };
            let bad = !is_pure_navigation(path)
                || jq::walk::any_subexpr(path, &mut |e| {
                    use Expr as E;
                    matches!(
                        e,
                        E::RecursiveDescent
                            | E::RecursiveDescentWithKeys
                            | E::Slice { .. }
                            | E::Comma(_)
                    )
                });
            if bad {
                return Ok(None);
            }
            (MapMetaTarget::Update { path, body }, body)
        }
        _ => return Ok(None),
    };
    if jq::walk::any_subexpr_outside_omit_keys(body, &mut |e| {
        non_update_meta_rhs(e).is_some_and(reads_node_context)
    }) {
        return Ok(None);
    }
    let start = sink.report_count();
    let (prefix, tail) = (&stages[..idx], &stages[idx + 1..]);
    let docs = if prefix.is_empty() {
        let snap = to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor));
        let Some(pair) = sink.materialize(DiagStyle::Yq, snap, &no_location()) else {
            return Ok(Some(Vec::new()));
        };
        vec![pair]
    } else {
        let _pause = PauseDomOrigins::enter();
        let docs =
            evaluate_yaml_cursor_in_document(cursor, &pipe_of(prefix), sink, true, false, false)?;
        if meta_failed(sink, start) {
            return Ok(Some(Vec::new()));
        }
        docs
    };
    let mut out_docs = Vec::with_capacity(docs.len());
    for (mut val, mut tree) in docs {
        match target {
            MapMetaTarget::Direct(body) => {
                match apply_map_meta_to_pair(body, val, tree, false, sink, start)? {
                    Some(pair) => out_docs.push(pair),
                    None => return Ok(Some(Vec::new())),
                }
            }
            MapMetaTarget::Update { path, body } => {
                let path_expr = Expr::Builtin(Builtin::Path(Box::new(path.clone())));
                let (mut paths, mut missing) = (Vec::new(), false);
                for pv in evaluate_input_quiet(&val, &path_expr).unwrap_or_default() {
                    let Some(p) = meta_path_from_value(&pv, &val) else {
                        continue; // patchcov: coverage tolerate-line reason="defensive: pure navigation yields path arrays"
                    };
                    if owned_value_at(&val, &p).is_some() {
                        paths.push(p);
                    } else {
                        missing = true;
                    }
                }
                if paths.is_empty() && missing {
                    let noop = Expr::Update {
                        path: Box::new(path.clone()),
                        filter: Box::new(Expr::Builtin(Builtin::Map(Box::new(Expr::Identity)))),
                    };
                    let mut created = eval_with_reindexed_doc(
                        &val,
                        &tree,
                        &noop,
                        sink,
                        ReindexEval::Document(MAP_META_INNER_FLAGS),
                    )?;
                    if meta_failed(sink, start) {
                        return Ok(Some(Vec::new()));
                    }
                    out_docs.append(&mut created);
                    continue;
                }
                for p in paths {
                    let Some(sv) = owned_value_at(&val, &p).cloned() else {
                        continue; // patchcov: coverage tolerate-line reason="defensive: earlier loop confirmed path exists"
                    };
                    let st = tree_steps_of(&p)
                        .iter()
                        .fold(&tree, |n, s| match s {
                            TreeStep::Key(k) => n.field(k),
                            TreeStep::Index(i) => n.at_index(*i),
                        })
                        .clone();
                    let Some((nv, nt)) = apply_map_meta_to_pair(body, sv, st, true, sink, start)?
                    else {
                        return Ok(Some(Vec::new()));
                    };
                    set_pair_at_path(&mut val, &mut tree, &p, nv, nt);
                }
                out_docs.push((val, tree));
            }
        }
    }
    if !tail.is_empty() {
        return eval_tail_over_docs(out_docs, &pipe_of(tail), sink, flags, start).map(Some);
    }
    if flags.need_comments {
        let unwrap = !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
        for (value, comments) in &mut out_docs {
            if unwrap {
                unwrap_bare_scalar_tree(value, comments, false);
            }
            defer_held_line_comments(value, comments, flags.strip_style);
            if flags.strip_style {
                *comments = strip_presentation_style(value, comments);
            }
            enforce_anchor_soundness_printed(value, comments, flags.sort_keys, None);
        }
    }
    Ok(Some(out_docs))
}

#[cold]
#[inline(never)]
fn apply_map_meta_to_pair(
    body: &Expr,
    val: OwnedValue,
    tree: CommentTree,
    keep_meta: bool,
    sink: &mut ErrorSink,
    start: usize,
) -> Result<Option<ResultWithComments>> {
    let elems: Vec<ResultWithComments> = match &val {
        OwnedValue::Array(items) if !items.is_empty() => items
            .iter()
            .enumerate()
            .map(|(i, v)| (v.clone(), tree.at_index(i).clone()))
            .collect(),
        OwnedValue::Object(map) if !map.is_empty() => map
            .iter()
            .map(|(k, v)| (v.clone(), tree.field(k).clone()))
            .collect(),
        OwnedValue::Null => {
            let mut meta = tree.meta().clone();
            if meta.tag().is_some_and(is_custom_tag) {
                return Ok(Some((val, tree)));
            }
            if matches!(meta.anchor, Some(AnchorMark::Aliases(_))) {
                meta.anchor = None;
            }
            return Ok(Some((
                OwnedValue::array_from(Vec::new()),
                CommentTree::array(meta, Vec::new()),
            )));
        }
        _ => return Ok(Some((val, tree))),
    };
    let elem_vals: Vec<OwnedValue> = elems.iter().map(|(v, _)| v.clone()).collect();
    let Some(effective) = pin_map_meta_rhs(body, &elem_vals, sink) else {
        return Ok(None);
    };
    let _wrap = WrapScalarsGuard::enable();
    let (mut vals, mut trees) = (Vec::with_capacity(elems.len()), Vec::new());
    for (ev, et) in &elems {
        let m = eval_with_reindexed_doc(
            ev,
            et,
            &effective,
            sink,
            ReindexEval::Document(MAP_META_INNER_FLAGS),
        )?;
        if meta_failed(sink, start) {
            return Ok(None);
        }
        for (mv, mt) in m {
            vals.push(mv);
            trees.push(mt);
        }
    }
    let mut meta = tree.meta().clone();
    if !keep_meta {
        meta.comment = None;
        meta.anchor = None;
        meta = meta
            .with_head_foot(Vec::new(), Vec::new())
            .with_preamble(None);
        if meta.tag().is_some() {
            meta = meta.with_tag(Some("!!seq".to_string()));
        }
    } else if matches!(meta.anchor, Some(AnchorMark::Aliases(_))) {
        meta.anchor = None;
    }
    Ok(Some((
        OwnedValue::array_from(vals),
        CommentTree::array(meta, trees),
    )))
}

/// Pin non-update metadata RHS in `map(...)` to the first surviving text (checking all for errors).
#[cold]
#[inline(never)]
fn pin_map_meta_rhs(body: &Expr, elems: &[OwnedValue], sink: &mut ErrorSink) -> Option<Expr> {
    let mut stages = Vec::new();
    flatten_plain_pipe(body, &mut stages);
    if !stages.iter().any(|s| is_pinnable_meta_assign(s)) {
        return Some(body.clone());
    }
    let (mut cur, mut out) = (elems.to_vec(), Vec::with_capacity(stages.len()));
    let at = AliasRead {
        tree: None,
        base: &[],
    };
    for stage in stages {
        let u = strip_parens(stage);
        if is_pinnable_meta_assign(u) && !cur.is_empty() {
            let Expr::MetaAssign {
                target,
                slot,
                value,
                ..
            } = u
            else {
                return Some(body.clone()); // patchcov: coverage tolerate-line reason="unreachable: `is_pinnable_meta_assign` matched `MetaAssign`"
            };
            let mut picked = None;
            for elem in &cur {
                if let MetaRhsAnswer::Text(s) = meta_rhs_answer(elem, value, at, sink)? {
                    if picked.is_none() {
                        picked = Some(s);
                    }
                }
            }
            out.push(Expr::MetaAssign {
                target: target.clone(),
                slot: *slot,
                value: Box::new(Expr::Literal(Literal::String(
                    picked.unwrap_or_default().into(),
                ))),
                is_update: false,
            });
            continue;
        }
        if !is_value_identity_stage(u) && !matches!(u, Expr::MetaAssign { .. }) {
            let mut next = Vec::new();
            for elem in &cur {
                let Some(vals) = evaluate_input_quiet(elem, u) else {
                    return Some(body.clone());
                };
                next.extend(vals);
            }
            cur = next;
        }
        out.push(stage.clone());
    }
    Some(pipe_of(&out.iter().collect::<Vec<_>>()))
}

#[cold]
#[inline(never)]
fn set_pair_at_path(
    root_val: &mut OwnedValue,
    root_tree: &mut CommentTree,
    path: &[MetaPathStep],
    new_val: OwnedValue,
    new_tree: CommentTree,
) {
    let Some(dst) = owned_value_at_mut(root_val, path) else {
        return; // patchcov: coverage tolerate-line reason="defensive: caller passes existing paths"
    };
    *dst = new_val;
    let Some((last, parents)) = path.split_last() else {
        *root_tree = new_tree;
        return;
    };
    let (mut node, mut val) = (root_tree, &*root_val);
    for step in parents {
        unfold_members(node, val);
        match (node, val, step) {
            (CommentTree::Object(_, f, _), OwnedValue::Object(vf), MetaPathStep::Key(k)) => {
                let Some(nv) = vf.get(k) else { return }; // patchcov: coverage tolerate-line reason="defensive: path verified above"
                val = nv;
                node = f.entry(k.clone()).or_insert_with(CommentTree::empty);
            }
            (CommentTree::Array(_, a), OwnedValue::Array(va), MetaPathStep::Index(i)) => {
                let Some(nv) = va.get(*i) else { return }; // patchcov: coverage tolerate-line reason="defensive: path verified above"
                val = nv;
                if *i >= a.len() {
                    a.resize(*i + 1, CommentTree::empty());
                }
                node = &mut a[*i];
            }
            _ => return, // patchcov: coverage tolerate-line reason="defensive: `unfold_members` aligned kinds"
        }
    }
    unfold_members(node, val);
    match (node, last) {
        (CommentTree::Object(_, f, _), MetaPathStep::Key(k)) => {
            f.insert(k.clone(), new_tree);
        }
        (CommentTree::Array(_, a), MetaPathStep::Index(i)) => {
            if *i >= a.len() {
                a.resize(*i + 1, CommentTree::empty());
            }
            a[*i] = new_tree;
        }
        _ => {} // patchcov: coverage tolerate-line reason="defensive: `unfold_members` aligned kinds"
    }
}

/// Re-index a staged metadata write's prefix, or substitute a single-value `as $var` (#9297).
#[cold]
#[inline(never)]
fn evaluate_staged_metadata_write<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    let reports_start = sink.report_count();
    if let Expr::As {
        expr: source,
        var,
        body,
    } = strip_parens(expr)
    {
        if !holds_write(source)
            && !condition_has_effect(source)
            && jq::walk::any_subexpr(body, &mut |e| matches!(e, Expr::Var(v) if v == var))
            && (stage_needs_cursor_metadata(body) || split_staged_metadata_write(body).is_some())
        {
            let bound =
                evaluate_yaml_cursor_in_document(cursor, source, sink, false, false, false)?;
            if sink.report_count() != reports_start || sink.halted().is_some() {
                return Ok(Some(Vec::new()));
            }
            if let [(val, _)] = bound.as_slice() {
                let sub = jq::substitute_vars_yq(body, [(var.as_str(), val)]);
                return eval_expr_on_state(&None, cursor, &sub, sink, flags).map(Some);
            }
        }
    }
    let Some((prefix, tail)) = split_staged_metadata_write(expr) else {
        return Ok(None);
    };
    // #4223: re-indexing a navigated subtree of an aliased document drops external `*alias` /
    // `<<: *alias` links and expands them into plain copies; keep the live `alias_identity` route.
    if cursor.index().has_aliases() && navigated_write_may_share(expr, cursor) {
        return Ok(None);
    }
    let _pause = PauseDomOrigins::enter();
    let docs = evaluate_yaml_cursor_in_document(cursor, &prefix, sink, true, false, false)?;
    if sink.report_count() != reports_start || sink.halted().is_some() {
        return Ok(Some(Vec::new()));
    }
    eval_tail_over_docs(docs, &tail, sink, flags, reports_start).map(Some)
}

mod meta_resolve;
use meta_resolve::*;

mod meta_apply;
use meta_apply::*;

/// `NAV | WRITE... | REST`, where `REST` reads `parent` (#9102). yq writes in place, so `parent` of
/// any written node shows every write; here the node's ancestors are the ones from before the
/// write. So the writes go into the whole document first, `(NAV) |= (WRITE | ...)`, and
/// `NAV | REST` reads what they leave.
struct WriteThenParent<'e> {
    /// Fields, indexes and `.[]`, which select the same positions after the write, and `select`,
    /// which may not: it is resolved to the positions it picks before the write (#9110).
    nav: Vec<&'e Expr>,
    writes: Vec<&'e Expr>,
    rest: Vec<&'e Expr>,
}

impl WriteThenParent<'_> {
    /// The navigation to the written nodes, or `None` to leave the filter as it is: a `select`
    /// picked nothing, a node is at a key that no navigation spells or at the same path as
    /// another, or `setpath` would reach more than one node, which yq refuses and the ordinary
    /// route does too (#9096).
    fn target<W: AsRef<[u64]> + Clone>(
        &self,
        cursor: YamlCursor<'_, W>,
        sink: &mut ErrorSink,
    ) -> Result<Option<Expr>> {
        let sets_path = self
            .writes
            .iter()
            .any(|stage| matches!(strip_parens(stage), Expr::Builtin(Builtin::SetPath(..))));
        let selects = self.nav.iter().any(|stage| is_select_stage(stage));
        if !sets_path && !selects {
            return Ok(Some(pipe_of(&self.nav)));
        }
        let path = Expr::Builtin(Builtin::PathNoArg);
        let listed: Vec<&Expr> = self.nav.iter().copied().chain([&path]).collect();
        let paths = eval_write_on_state(&None, cursor, &pipe_of(&listed), sink)?;
        if !selects {
            // Without a `select` the navigation selects the same positions after the write, so the
            // paths only say how many nodes `setpath` would reach; a node that does not exist yet
            // (`.a.nope | setpath(["q"]; 1)`) is written by its own navigation all the same.
            return Ok((paths.len() <= 1).then(|| pipe_of(&self.nav)));
        }
        let docs = eval_write_on_state(&None, cursor, &Expr::Identity, sink)?;
        let Some((doc, _)) = docs.first() else {
            return Ok(None);
        };
        let mut seen = std::collections::BTreeSet::new();
        let Some(mut targets) = paths
            .iter()
            .map(|(path, _)| {
                (path_spells_a_node(doc, path) && seen.insert(format!("{path:?}")))
                    .then(|| path_as_navigation(path))
                    .flatten()
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(None);
        };
        Ok(match targets.len() {
            0 => None,
            1 => targets.pop(),
            _ if sets_path => None,
            _ => Some(Expr::Comma(targets)),
        })
    }

    /// The write over the whole document, and the reads to run over what it leaves.
    fn around(&self, target: Expr) -> (Expr, Expr) {
        let tail: Vec<&Expr> = core::iter::once(&target)
            .chain(self.rest.iter().copied())
            .collect();
        let tail = pipe_of(&tail);
        let write = Expr::Update {
            path: Box::new(target),
            filter: Box::new(pipe_of(&self.writes)),
        };
        (write, tail)
    }
}

/// Whether `path`, a `path` result, names the same node of `doc` when spelled as a navigation: a
/// string is a mapping's key and an integer a sequence's index. yq reports the key `0x1F` as the
/// integer 31, which `.[31]` does not find there, and would write as a new key.
fn path_spells_a_node(doc: &OwnedValue, path: &OwnedValue) -> bool {
    let Some(components) = path.as_array() else {
        return false;
    };
    let mut at = doc;
    for component in components {
        let next = if let Some(fields) = at.as_object() {
            component.as_str().and_then(|key| fields.get(key))
        } else {
            at.as_array()
                .and_then(|items| items.get(usize::try_from(component.as_i64()?).ok()?))
        };
        let Some(next) = next else {
            return false;
        };
        at = next;
    }
    true
}

/// The navigation that `path`, a `path` result, spells: `.a[0]` for `["a", 0]`.
fn path_as_navigation(path: &OwnedValue) -> Option<Expr> {
    let OwnedValue::Array(components) = path else {
        return None;
    };
    let steps = components
        .iter()
        .map(|component| match component {
            OwnedValue::String(key) => Some(Expr::Field(key.to_string())),
            other => Some(Expr::Index {
                idx: other.as_i64()?,
                key: None,
            }),
        })
        .collect::<Option<Vec<_>>>()?;
    let steps: Vec<&Expr> = steps.iter().collect();
    (!steps.is_empty()).then(|| pipe_of(&steps))
}

fn is_select_stage(stage: &Expr) -> bool {
    matches!(strip_parens(stage), Expr::Builtin(Builtin::Select(_)))
}

/// `expr` as a [`WriteThenParent`]. A write that asks its node where it stands (`.x = key`) is left
/// alone, as is a `del` that could remove the node itself (`del(.)`, `del(select(..))`). So is a
/// filter that reads where in the source a node is (`line`, `filename`): the written document is
/// read back from its own text, where those differ.
fn split_write_then_parent(expr: &Expr) -> Option<WriteThenParent<'_>> {
    let reads_source_position = jq::walk::contains_builtin(expr, |b| {
        matches!(
            b,
            Builtin::Line
                | Builtin::Column
                | Builtin::DocumentIndex
                | Builtin::FileIndex
                | Builtin::Filename
                | Builtin::InputLineNumber
                | Builtin::AtOffset(_)
                | Builtin::AtPosition(..)
        )
    });
    if reads_source_position {
        return None;
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    fn navigates(stage: &Expr) -> bool {
        match strip_parens(stage) {
            Expr::Iterate | Expr::Index { .. } => true,
            Expr::Optional(inner) => navigates(inner),
            other => static_nav_steps(other).is_some_and(|steps| !steps.is_empty()),
        }
    }
    let writes = |stage: &Expr| {
        let written = match strip_parens(stage) {
            Expr::Assign { .. }
            | Expr::Update { .. }
            | Expr::CompoundAssign { .. }
            | Expr::AlternativeAssign { .. }
            | Expr::Builtin(Builtin::SetPath(..) | Builtin::SortKeys(_)) => true,
            Expr::Builtin(Builtin::Del(path)) => {
                let mut targets = Vec::new();
                flatten_plain_pipe(path, &mut targets);
                targets.iter().all(|target| navigates(target))
            }
            _ => false,
        };
        written && !reads_node_context(stage)
    };
    let nav = stages
        .iter()
        .take_while(|stage| navigates(stage) || is_select_stage(stage))
        .count();
    let end = nav
        + stages[nav..]
            .iter()
            .take_while(|stage| writes(stage))
            .count();
    let reads_parent = stages[end..].iter().any(|stage| {
        jq::walk::contains_builtin(stage, |b| {
            matches!(b, Builtin::Parent | Builtin::ParentN(_))
        })
    });
    if !stages[..nav].iter().any(|stage| navigates(stage)) || end == nav || !reads_parent {
        return None;
    }
    Some(WriteThenParent {
        nav: stages[..nav].to_vec(),
        writes: stages[nav..end].to_vec(),
        rest: stages[end..].to_vec(),
    })
}

/// The top-level pipe stages of `expr`, looking through parenthesised pipes only.
fn flatten_plain_pipe<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::Pipe(stages) => stages.iter().for_each(|s| flatten_plain_pipe(s, out)),
        Expr::Paren(inner) if matches!(strip_parens(inner), Expr::Pipe(_)) => {
            flatten_plain_pipe(strip_parens(inner), out);
        }
        other => out.push(other),
    }
}

/// `parts` as one expression: the stage itself, or the pipe of them.
fn pipe_of(parts: &[&Expr]) -> Expr {
    match parts {
        [one] => (*one).clone(),
        many => Expr::Pipe(many.iter().map(|e| (*e).clone()).collect()),
    }
}

/// Whether `expr` is a pipe of writes to the document followed by stages that only read it
/// (`.a.p = 2 | [.b]`, `.[0].p = 2 | .[1:]`), a shape [`is_alias_sensitive_assign`] refuses because
/// its result is not the document (#8774). The writes still have to see which positions share a
/// node, or an alias is read back with the value from before them. The evaluator's own redirect does
/// that whatever their paths are (#9295), with two exceptions that keep another route:
///
/// - A path that descends with `..` reaches a shared node once for each alias in our copy of the
///   document and only once in yq (`(.. | select(tag == "!!int")) |= . + 1 | [.a]`).
/// - A last write that deletes a list item, after none but writes at one fixed position each
///   (`.a.p = 2 | del(.a.l[0]) | [.a, .b]`): [`evaluate_alias_write_remainder`] gets those right
///   and also keeps the marks of what is read.
fn writes_before_reads(expr: &Expr) -> bool {
    fn descends(path: &Expr) -> bool {
        jq::walk::any_subexpr(path, &mut |e| {
            matches!(
                e,
                Expr::RecursiveDescent
                    | Expr::RecursiveDescentWithKeys
                    | Expr::Builtin(Builtin::Recurse | Builtin::RecurseDown | Builtin::RecurseF(_))
            )
        })
    }
    fn deletes_list_item(stage: &Expr) -> bool {
        fn names_one(path: &Expr) -> bool {
            match path {
                Expr::Index { .. } => true,
                Expr::Paren(inner) | Expr::Optional(inner) => names_one(inner),
                Expr::Comma(items) => items.iter().any(names_one),
                Expr::Pipe(stages) => stages.last().is_some_and(names_one),
                _ => false,
            }
        }
        matches!(stage, Expr::Builtin(Builtin::Del(path)) if names_one(path))
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let Some(last) = stages.iter().rposition(|stage| !only_reads(stage)) else {
        return false;
    };
    if last + 1 == stages.len() {
        return false;
    }
    let mut all_fixed = true;
    for (at, stage) in stages[..=last].iter().enumerate() {
        let (path, body_writes) = match strip_parens(stage) {
            Expr::Identity => continue,
            Expr::Update { path, filter } => (path, holds_write(filter)),
            Expr::Assign { path, .. }
            | Expr::CompoundAssign { path, .. }
            | Expr::AlternativeAssign { path, .. }
            | Expr::Builtin(Builtin::Del(path)) => (path, false),
            _ => return false,
        };
        if descends(path) {
            return false;
        }
        all_fixed &= at == last || (!body_writes && static_nav_steps(path).is_some());
    }
    !(all_fixed && deletes_list_item(strip_parens(stages[last])))
}

/// Whether no write in `targets` moves or replaces what `groups` records, so that copying each
/// anchor's new value to its aliases by position is right: none writes where an alias stands or
/// above one, and none replaces a node that holds an anchor below it (yq's aliases keep the old
/// node there). A target through an alias is checked where the redirect moves it, too.
fn writes_leave_aliases_in_place(
    targets: &[Vec<OwnedValue>],
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> bool {
    let in_place = |path: &[OwnedValue]| {
        !groups.iter().any(|(anchor, aliases)| {
            (path.len() < anchor.len() && path_starts_with(anchor, path))
                || aliases.iter().any(|alias| path_starts_with(alias, path))
        })
    };
    let hops = groups
        .iter()
        .map(|(_, aliases)| aliases.len())
        .sum::<usize>()
        + 1;
    targets.iter().all(|target| {
        let mut path = target.clone();
        for _ in 0..hops {
            if !in_place(&path) {
                return false;
            }
            let through = (1..path.len()).find_map(|cut| {
                let (anchor, _) = groups
                    .iter()
                    .find(|(_, aliases)| aliases.iter().any(|a| path_eq(a, &path[..cut])))?;
                Some(anchor.iter().chain(&path[cut..]).cloned().collect())
            });
            match through {
                Some(moved) => path = moved,
                None => return true,
            }
        }
        // A cycle of aliases.
        false
    })
}

/// Output presentation flags threaded through the `#8717` alias write-then-tail helpers.
#[derive(Clone, Copy)]
struct AliasEvalFlags {
    need_comments: bool,
    strip_style: bool,
    sort_keys: bool,
}

impl AliasEvalFlags {
    /// Intermediate document evaluation that preserves presentation and anchors for a later stage.
    const INNER: Self = Self {
        need_comments: true,
        strip_style: false,
        sort_keys: false,
    };
}

/// Static path steps from a literal array expression (`["y", 0]`) for `setpath`/`delpaths`.
fn literal_owned_path_steps(expr: &Expr) -> Option<Vec<OwnedValue>> {
    let Expr::Array(inner) = strip_parens(expr) else {
        return None;
    };
    let items: Vec<&Expr> = match strip_parens(inner) {
        Expr::Comma(items) => items.iter().collect(),
        Expr::Builtin(Builtin::Empty) => return Some(Vec::new()),
        single => vec![single],
    };
    let mut path = Vec::with_capacity(items.len());
    for item in items {
        match strip_parens(item) {
            Expr::Literal(Literal::String(s)) => path.push(OwnedValue::String(s.clone())),
            Expr::Literal(Literal::Int(i) | Literal::NumberLiteral(NumberRepr::Int(i), _))
                if *i >= 0 =>
            {
                path.push(OwnedValue::Int(*i));
            }
            _ => return None,
        }
    }
    Some(path)
}

/// Static path steps as `OwnedValue` keys/indices, matching `collect_alias_groups`.
fn steps_to_owned_path(steps: &[TreeStep<'_>]) -> Vec<OwnedValue> {
    steps
        .iter()
        .map(|step| match step {
            TreeStep::Key(name) => OwnedValue::String((*name).to_string().into()),
            TreeStep::Index(slot) => OwnedValue::Int(*slot as i64),
        })
        .collect()
}

/// Whether two static path steps name the same member, matching an AST integer step (`.m[0]`)
/// against a YAML mapping's stringified integer key (`0: *a`, #8726).
fn path_step_matches(a: &OwnedValue, b: &OwnedValue) -> bool {
    match (a, b) {
        (OwnedValue::String(s), OwnedValue::Int(i))
        | (OwnedValue::Int(i), OwnedValue::String(s)) => s.as_str() == i.to_string(),
        _ => a == b,
    }
}

fn path_eq(a: &[OwnedValue], b: &[OwnedValue]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| path_step_matches(x, y))
}

fn path_starts_with(path: &[OwnedValue], prefix: &[OwnedValue]) -> bool {
    path.len() >= prefix.len() && path_eq(&path[..prefix.len()], prefix)
}

fn path_strip_prefix<'a>(
    path: &'a [OwnedValue],
    prefix: &[OwnedValue],
) -> Option<&'a [OwnedValue]> {
    path_starts_with(path, prefix).then(|| &path[prefix.len()..])
}

/// Static write and `del` targets inside a safe alias-write expression (#8717).
struct SafeAliasWriteTargets {
    writes: Vec<Vec<OwnedValue>>,
    dels: Vec<Vec<OwnedValue>>,
}

impl SafeAliasWriteTargets {
    fn empty() -> Self {
        Self {
            writes: Vec::new(),
            dels: Vec::new(),
        }
    }

    fn redirect(
        &self,
        groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
        merged: &[jq::MergedMember],
    ) -> Self {
        Self {
            writes: self
                .writes
                .iter()
                .map(|w| redirect_path_through_aliases(w, groups, merged, false, false))
                .collect(),
            dels: self
                .dels
                .iter()
                .map(|d| redirect_path_through_aliases(d, groups, merged, false, false))
                .collect(),
        }
    }
}

/// Static write and `del` targets inside a shape-preserving write prefix (including `del`,
/// `setpath`, `delpaths`, `sort_keys`, `as`, and zero-arity `def` calls); `None` if any write
/// target is dynamic or unrecognised, or if `expr` contains a metadata write (#8717).
fn prefix_write_and_del_targets(expr: &Expr) -> Option<SafeAliasWriteTargets> {
    fn walk<'e>(
        expr: &'e Expr,
        scope: &mut DefScope<'e>,
        targets: &mut Vec<Vec<OwnedValue>>,
        dels: &mut Vec<Vec<OwnedValue>>,
    ) -> bool {
        match expr {
            Expr::Identity
            | Expr::Builtin(Builtin::Debug | Builtin::DebugMsg(_) | Builtin::SortKeys(_)) => true,
            // Allow filtering stages (`select(...)`, `empty`) only *before* any write so a
            // post-write filter (`(.y[0] = 9 | select(false)), .x`) splits off the write prefix
            // and commits its mutation before the filter runs (#8717).
            Expr::Builtin(Builtin::Select(_) | Builtin::Empty) => targets.is_empty(),
            Expr::Assign { path, .. }
            | Expr::Update { path, .. }
            | Expr::CompoundAssign { path, .. }
            | Expr::AlternativeAssign { path, .. } => {
                let Some(steps) = static_nav_steps(path) else {
                    return false;
                };
                targets.push(steps_to_owned_path(&steps));
                true
            }
            Expr::Builtin(Builtin::Del(path)) => {
                let Some(steps) = static_nav_steps(path) else {
                    return false;
                };
                let owned = steps_to_owned_path(&steps);
                dels.push(owned.clone());
                targets.push(owned);
                true
            }
            Expr::Builtin(Builtin::SetPath(path_expr, _)) => {
                let Some(path) = literal_owned_path_steps(path_expr) else {
                    return false;
                };
                targets.push(path);
                true
            }
            Expr::Builtin(Builtin::DelPaths(paths_expr)) => {
                let Expr::Array(inner) = strip_parens(paths_expr) else {
                    return false;
                };
                let items: Vec<&Expr> = match strip_parens(inner) {
                    Expr::Comma(items) => items.iter().collect(),
                    Expr::Builtin(Builtin::Empty) => return true,
                    single => vec![single],
                };
                for item in items {
                    let Some(path) = literal_owned_path_steps(item) else {
                        return false;
                    };
                    dels.push(path.clone());
                    targets.push(path);
                }
                true
            }
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, scope, targets, dels),
            Expr::Pipe(stages) => stages.iter().all(|s| walk(s, scope, targets, dels)),
            Expr::As { body, .. } | Expr::AsPattern { body, .. } => {
                walk(body, scope, targets, dels)
            }
            Expr::YqAsWithOuter(b) => walk(&b.body, scope, targets, dels),
            Expr::FuncDef {
                name,
                params,
                body,
                then,
                ..
            } => {
                let def = jq::VisibleDef {
                    name,
                    arity: params.len(),
                    body,
                    outer: scope.depth(),
                };
                scope.with_def(def, |scope| walk(then, scope, targets, dels))
            }
            Expr::FuncCall { name, args, .. } => {
                scope.resolve(name, args.len()).is_some_and(|def| {
                    scope.in_def_body(def, false, |scope| walk(def.body, scope, targets, dels))
                })
            }
            _ => false,
        }
    }

    let mut writes = Vec::new();
    let mut dels = Vec::new();
    walk(expr, &mut DefScope::default(), &mut writes, &mut dels)
        .then_some(SafeAliasWriteTargets { writes, dels })
}

/// Follow alias prefixes in `groups` and merge-member homes in `merged` to map `target` onto the
/// underlying anchor/source path (#8717).
fn redirect_path_through_aliases(
    target: &[OwnedValue],
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    merged: &[jq::MergedMember],
    include_terminal_alias: bool,
    use_render_home: bool,
) -> Vec<OwnedValue> {
    let hops = groups
        .iter()
        .map(|(_, aliases)| aliases.len())
        .sum::<usize>()
        + merged.len()
        + 1;
    let mut path = target.to_vec();
    for _ in 0..hops {
        let max_alias_cut = if include_terminal_alias {
            path.len() + 1
        } else {
            path.len()
        };
        let through_alias = (1..max_alias_cut).find_map(|cut| {
            let (anchor, _) = groups
                .iter()
                .find(|(_, aliases)| aliases.iter().any(|a| path_eq(a, &path[..cut])))?;
            Some(anchor.iter().chain(&path[cut..]).cloned().collect())
        });
        if let Some(moved) = through_alias {
            path = moved;
            continue;
        }
        let through_merge = (1..=path.len()).find_map(|cut| {
            let m = merged.iter().find(|m| path_eq(&m.member, &path[..cut]))?;
            let home = if use_render_home {
                &m.render_home
            } else {
                &m.write_home
            };
            Some(home.iter().chain(&path[cut..]).cloned().collect())
        });
        match through_merge {
            Some(moved) => path = moved,
            None => break,
        }
    }
    path
}

/// Whether deleting `del` removes the node at `read` or shifts an index along `read`.
fn path_invalidated_by_del(read: &[OwnedValue], del: &[OwnedValue]) -> bool {
    if path_starts_with(read, del) {
        return true;
    }
    if let Some((OwnedValue::Int(del_idx), parent)) = del.split_last() {
        if let Some(OwnedValue::Int(read_idx)) =
            path_strip_prefix(read, parent).and_then(|rest| rest.first())
        {
            return *read_idx >= *del_idx;
        }
    }
    false
}

/// If `expr` is a shape-preserving write whose targets leave tracked anchors/aliases in place,
/// return its static write and `del` targets; `None` otherwise (#8717).
fn safe_alias_write_targets(
    expr: &Expr,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> Option<SafeAliasWriteTargets> {
    if !is_alias_sensitive_assign(expr) {
        return None;
    }
    let targets = prefix_write_and_del_targets(expr)?;
    writes_leave_aliases_in_place(&targets.writes, groups).then_some(targets)
}

/// One enclosing `FuncDef` peeled by [`peel_func_defs`].
struct PeeledDef<'e> {
    name: &'e str,
    params: &'e [jq::Param],
    body: &'e Expr,
}

/// Peel enclosing `Paren` and `FuncDef` wrappers from `expr`, returning the outer `FuncDef`s in
/// outermost-first order beside the inner expression.
fn peel_func_defs(mut expr: &Expr) -> (Vec<PeeledDef<'_>>, &Expr) {
    let mut defs = Vec::new();
    loop {
        expr = strip_parens(expr);
        if let Expr::FuncDef {
            name,
            params,
            body,
            then,
            ..
        } = expr
        {
            defs.push(PeeledDef {
                name: name.as_str(),
                params: params.as_slice(),
                body: body.as_ref(),
            });
            expr = then;
        } else {
            return (defs, expr);
        }
    }
}

/// Re-wrap `inner` with `defs` (outermost-first), resetting each `FuncDef`'s cached `bound` field
/// because `then` changed.
fn wrap_func_defs(defs: &[PeeledDef<'_>], mut inner: Expr) -> Expr {
    for def in defs.iter().rev() {
        inner = Expr::FuncDef {
            name: def.name.to_string(),
            params: def.params.to_vec(),
            body: Box::new(def.body.clone()),
            then: Box::new(inner),
            bound: jq::FuncDefBound::default(),
        };
    }
    inner
}

/// If `inner` is a zero-arity call to the innermost definition in `defs` and that definition is
/// not self-recursive, return a clone of its body so a pipe/comma inside the `def` can be split.
fn expand_tail_zero_arity_call(defs: &[PeeledDef<'_>], inner: &Expr) -> Option<Expr> {
    let Expr::FuncCall { name, args, .. } = strip_parens(inner) else {
        return None;
    };
    let def = defs.last()?;
    let recursive = jq::walk::any_subexpr(
        def.body,
        &mut |e| matches!(e, Expr::FuncCall { name: n, .. } if n == def.name),
    );
    (args.is_empty() && def.name == name && def.params.is_empty() && !recursive)
        .then(|| def.body.clone())
}

/// Peel enclosing `FuncDef` wrappers from `expr` and inline a non-recursive tail zero-arity call
/// to the innermost definition.
fn peel_and_expand(expr: &Expr) -> (Vec<PeeledDef<'_>>, std::borrow::Cow<'_, Expr>) {
    let (defs, inner) = peel_func_defs(expr);
    let inner = match expand_tail_zero_arity_call(&defs, inner) {
        Some(body) => std::borrow::Cow::Owned(body),
        None => std::borrow::Cow::Borrowed(inner),
    };
    (defs, inner)
}

/// Split a pipe (possibly wrapped in `FuncDef`/`Paren`) into its longest leading safe alias-write
/// prefix, non-empty tail, and static write/`del` targets (#8717).
fn split_safe_alias_write_prefix(
    expr: &Expr,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> Option<(Expr, Expr, SafeAliasWriteTargets)> {
    let (defs, inner) = peel_and_expand(expr);
    let mut stages = Vec::new();
    flatten_plain_pipe(&inner, &mut stages);
    if stages.len() < 2 {
        return None;
    }
    for split in (0..stages.len() - 1).rev() {
        let prefix = wrap_func_defs(&defs, pipe_of(&stages[..=split]));
        if let Some(targets) = safe_alias_write_targets(&prefix, groups) {
            let tail = wrap_func_defs(&defs, pipe_of(&stages[split + 1..]));
            return Some((prefix, tail, targets));
        }
    }
    None
}

/// Whether any branch of `raw_branches` (wrapped with `defs`) is a safe alias write or starts with
/// one.
fn any_safe_comma_write(
    raw_branches: &[&Expr],
    defs: &[PeeledDef<'_>],
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> bool {
    raw_branches.iter().any(|b| {
        let wrapped = wrap_func_defs(defs, (*b).clone());
        safe_alias_write_targets(&wrapped, groups).is_some()
            || split_safe_alias_write_prefix(&wrapped, groups).is_some()
    })
}

/// Whether `expr` has a shape handled by [`evaluate_alias_write_remainder`] (or
/// [`split_trailing_static_nav`]), checked statically before evaluating an `as` source or
/// construction (#8717).
fn has_alias_write_remainder_shape(
    expr: &Expr,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> bool {
    if count_meta_assigns(expr) > 0 || !holds_write(expr) {
        return false;
    }
    if split_trailing_static_nav(expr).is_some() {
        return true;
    }
    let (defs, inner) = peel_and_expand(expr);
    if let Expr::As { body, .. } = &*inner {
        return has_alias_write_remainder_shape(&wrap_func_defs(&defs, (**body).clone()), groups);
    }
    if let Expr::YqAsWithOuter(b) = &*inner {
        return has_alias_write_remainder_shape(&wrap_func_defs(&defs, b.body.clone()), groups);
    }
    if let Some(raw_branches) = top_level_comma_branches(&inner) {
        return any_safe_comma_write(&raw_branches, &defs, groups);
    }
    if let Expr::Array(body) = &*inner {
        let wrapped = wrap_func_defs(&defs, (**body).clone());
        return safe_alias_write_targets(&wrapped, groups).is_some()
            || has_alias_write_remainder_shape(&wrapped, groups)
            || writes_moved_before_navigation(&wrapped, true, &|_| true).is_some();
    }
    if let Expr::Object(entries) = &*inner {
        return entries
            .iter()
            .all(|e| matches!(e.key, ObjectKey::Literal(_)))
            && entries.iter().any(|e| {
                let wrapped = wrap_func_defs(&defs, e.value.clone());
                safe_alias_write_targets(&wrapped, groups).is_some()
                    || has_alias_write_remainder_shape(&wrapped, groups)
            });
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(&inner, &mut stages);
    stages.len() >= 2
        && (top_level_comma_branches(stages[0])
            .is_some_and(|branches| any_safe_comma_write(&branches, &defs, groups))
            || (0..stages.len() - 1).rev().any(|split| {
                safe_alias_write_targets(&wrap_func_defs(&defs, pipe_of(&stages[..=split])), groups)
                    .is_some()
            }))
}

/// Serialize a written `(value, comments)` pair into sound YAML text for re-indexing into a live
/// [`YamlCursor`], preserving anchors, aliases, merge keys, tags, styles and comments (#8717).
fn serialize_for_reindex(value: &OwnedValue, comments: &CommentTree) -> String {
    let mut value = value.clone();
    let mut comments = comments.clone();
    enforce_anchor_soundness_printed(&mut value, &mut comments, false, None);
    let config = OutputConfig {
        output_format: OutputFormat::Yaml,
        compact: false,
        raw_output: false,
        nul_output: false,
        join_output: false,
        ascii_output: false,
        sort_keys: false,
        no_doc: true,
        no_doc_flag: false,
        indent_str: "  ".to_string(),
        compact_seq_indent: false,
        use_color: false,
        json_sourced_floats: false,
    };
    let root_indent = if matches!(value, OwnedValue::String(_)) {
        "  "
    } else {
        ""
    };
    let rendered = emit_yaml_value(&value, &comments, &config, root_indent, false);
    let is_collection = matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_));
    let anchor = comments.declared_anchor().filter(|_| is_collection);
    let tag = block_container_tag(&value, &comments);
    let body = match (anchor, tag.as_deref()) {
        (None, None) => rendered,
        (Some(anchor), None) if is_flow_safe(&value, &comments) => {
            format!("&{anchor} {rendered}")
        }
        _ => format!("{}\n{rendered}", block_header(anchor, tag.as_deref())),
    };
    let head = prepend_head_comment_lines(String::new(), comments.meta().head_comment(), "");
    let head_is_leading = comments.meta().head_is_header();
    let body = if head_is_leading || head.is_empty() {
        body
    } else {
        format!("{head}{body}")
    };
    let mut leading = comments.meta().preamble().unwrap_or_default().to_string();
    if head_is_leading {
        leading.push_str(&head);
    }
    let body = if is_collection && !is_flow_safe(&value, &comments) {
        append_own_comment_line(body, comments.own(), "")
    } else {
        with_trailing_comment(body, &trailing_comment_suffix(&comments, ""))
    };
    let trailing = append_foot_comment_lines(String::new(), comments.meta().foot_comment(), "").0;
    let mut out = String::with_capacity(leading.len() + body.len() + trailing.len() + 2);
    out.push_str(&leading);
    out.push_str(&body);
    if !trailing.is_empty() {
        // Detach a document foot comment from the last child key/item with a blank line so
        // `YamlIndex::build_yq` re-attaches it to the document root rather than the last child.
        if is_collection && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&trailing);
    }
    // As the printer does: a keep-chomped block scalar (`|+`) that ends the document ends in a
    // line break of its own, and the one after it is part of its value (#9102).
    if trailing.is_empty() || !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Which entry point [`eval_with_reindexed_doc`] calls on the freshly built cursor.
#[derive(Clone, Copy)]
enum ReindexEval {
    Document(AliasEvalFlags),
    CoreInner,
}

/// Re-index `(value, tree)` into a live YAML cursor and evaluate `expr` against it, falling back
/// to owned evaluation if re-indexing declines (#8717).
fn eval_with_reindexed_doc(
    value: &OwnedValue,
    tree: &CommentTree,
    expr: &Expr,
    sink: &mut ErrorSink,
    mode: ReindexEval,
) -> Result<Vec<ResultWithComments>> {
    // The re-indexed buffer is a synthetic 1-document YAML stream (`document_index == Some(0)`),
    // so pause `DOM_ORIGINS` for its duration so it cannot overwrite the caller document's
    // per-result origins (#9474).
    let _pause_origins = PauseDomOrigins::enter();
    let yaml = serialize_for_reindex(value, tree);
    let bytes = yaml.as_bytes();
    if let Ok(mut index) = YamlIndex::build_yq(bytes) {
        index.render_merges_through_aliases_only();
        let root = index.root(bytes);
        if let YamlValue::Sequence(docs) = root.value() {
            if let Some((doc_cursor, _)) = docs.uncons_cursor() {
                return match mode {
                    ReindexEval::Document(flags) => evaluate_yaml_cursor_in_document(
                        doc_cursor,
                        expr,
                        sink,
                        flags.need_comments,
                        flags.strip_style,
                        flags.sort_keys,
                    ),
                    ReindexEval::CoreInner => evaluate_yaml_cursor_core(
                        doc_cursor,
                        expr,
                        sink,
                        true,
                        false,
                        false,
                        CoreRoute::inner(None),
                    ),
                };
            }
        }
    }
    Ok(evaluate_input(value, expr, sink)?
        .into_iter()
        .map(|v| (v, CommentTree::empty()))
        .collect())
}

/// Run a shape-preserving write `write_expr` against either `state` (re-indexed) or `cursor`.
fn eval_write_on_state<W: AsRef<[u64]> + Clone>(
    state: &Option<(OwnedValue, CommentTree)>,
    cursor: YamlCursor<'_, W>,
    write_expr: &Expr,
    sink: &mut ErrorSink,
) -> Result<Vec<ResultWithComments>> {
    if let Some((val, tree)) = state {
        eval_with_reindexed_doc(val, tree, write_expr, sink, ReindexEval::CoreInner)
    } else {
        evaluate_yaml_cursor_core(
            cursor,
            write_expr,
            sink,
            true,
            false,
            false,
            CoreRoute::inner(None),
        )
    }
}

/// Whether `node` carries a `<<` merge record naming more than one merge source (#9498).
fn is_multi_source_merge(node: &CommentTree) -> bool {
    node.meta().merge_record().is_some_and(|record| {
        record
            .slots
            .iter()
            .map(|slot| match slot {
                MergeSlotRecord::Merge(entry) => entry.anchors.len(),
                MergeSlotRecord::Local(_) => 0,
            })
            .sum::<usize>()
            > 1
    })
}

/// Whether walking `steps` passes through a mapping holding more than one `<<` source, whose
/// default-mode traversal reads the last source where the rendered owned value holds the first
/// (#9498).
#[inline(never)]
fn nav_crosses_multi_merge(tree: &CommentTree, steps: &[TreeStep<'_>]) -> bool {
    let mut node = tree;
    for step in steps {
        if is_multi_source_merge(node) {
            return true;
        }
        node = match step {
            TreeStep::Key(k) => node.field(k),
            TreeStep::Index(i) => node.at_index(*i),
        };
    }
    false
}

/// Navigate a written `(value, tree)` by a static navigation expression (`static_nav_steps_in`),
/// finalizing the result for `flags` without a serialize-and-reindex round-trip (#8717).
fn eval_static_nav_on_written_doc(
    value: &OwnedValue,
    tree: &CommentTree,
    nav: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    let Some(steps) = static_nav_steps_in(nav, Some(value)) else {
        return Ok(None);
    };
    if !succinctly::yaml::merge_anchor_to_spec() && nav_crosses_multi_merge(tree, &steps) {
        return Ok(None);
    }
    let navigated = match descend_value_and_tree(value, tree, &steps) {
        Some((mut nv, mut sub)) => {
            if !matches!(nv, OwnedValue::Object(_) | OwnedValue::Array(_)) {
                sub = CommentTree::leaf(NodeMeta::from_comment_and_style(
                    sub.own().map(str::to_string),
                    "",
                ));
            }
            finalize_written_doc(&mut nv, &mut sub, flags);
            vec![(nv, sub)]
        }
        None => evaluate_input(value, nav, sink)?
            .into_iter()
            .map(|nv| (nv, CommentTree::empty()))
            .collect(),
    };
    Ok(Some(navigated))
}

/// Evaluate `expr` against either `state` (static nav or re-indexed) or `cursor`.
fn eval_expr_on_state<W: AsRef<[u64]> + Clone>(
    state: &Option<(OwnedValue, CommentTree)>,
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Vec<ResultWithComments>> {
    if let Some((val, tree)) = state {
        if let Some(res) = eval_static_nav_on_written_doc(val, tree, expr, sink, flags)? {
            return Ok(res);
        }
        eval_with_reindexed_doc(val, tree, expr, sink, ReindexEval::Document(flags))
    } else {
        evaluate_yaml_cursor_in_document(
            cursor,
            expr,
            sink,
            flags.need_comments,
            flags.strip_style,
            flags.sort_keys,
        )
    }
}

/// Evaluate `tail` over a written `(value, tree)` document. Pure static navigations descend
/// directly into `(value, tree)`; when `tail` begins with a static navigation followed by a
/// context-free write (`.x | .[1] = 7`, `.x | del(.[1])`), slice the navigated subtree first so
/// its own presentation and any nested aliases inside it survive while outer aliases do not leak
/// onto the write (#8717).
fn eval_tail_on_written_doc(
    value: OwnedValue,
    tree: CommentTree,
    tail: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Vec<ResultWithComments>> {
    if let Some(res) = eval_static_nav_on_written_doc(&value, &tree, tail, sink, flags)? {
        return Ok(res);
    }
    let mut tail_stages = Vec::new();
    flatten_plain_pipe(tail, &mut tail_stages);
    let lead = tail_stages
        .iter()
        .take_while(|stage| static_nav_steps(stage).is_some_and(|steps| !steps.is_empty()))
        .count();
    if lead > 0 && lead < tail_stages.len() {
        let (nav_stages, rest_stages) = tail_stages.split_at(lead);
        let rest = pipe_of(rest_stages);
        if holds_write(&rest) && !reads_node_context(&rest) {
            let nav_expr = pipe_of(nav_stages);
            if let Some(steps) = static_nav_steps_in(&nav_expr, Some(&value)) {
                if let Some((sub_val, sub_tree)) = descend_value_and_tree(&value, &tree, &steps) {
                    return eval_with_reindexed_doc(
                        &sub_val,
                        &sub_tree,
                        &rest,
                        sink,
                        ReindexEval::Document(flags),
                    );
                }
            }
        }
    }
    eval_with_reindexed_doc(&value, &tree, tail, sink, ReindexEval::Document(flags))
}

/// Run `tail` across every `(value, tree)` in `docs`, aborting with empty output on any new error.
fn eval_tail_over_docs(
    docs: Vec<ResultWithComments>,
    tail: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
    reports_start: usize,
) -> Result<Vec<ResultWithComments>> {
    let mut out = Vec::new();
    for (val, tree) in docs {
        let res = eval_tail_on_written_doc(val, tree, tail, sink, flags)?;
        if sink.report_count() != reports_start {
            return Ok(Vec::new());
        }
        out.extend(res);
        if sink.halted().is_some() {
            break;
        }
    }
    Ok(out)
}

/// Finalize a document held by `CoreRoute::inner` for user-facing YAML/JSON output.
fn finalize_written_doc(value: &mut OwnedValue, tree: &mut CommentTree, flags: AliasEvalFlags) {
    if !flags.need_comments {
        *tree = CommentTree::empty();
        return;
    }
    defer_held_line_comments(value, tree, flags.strip_style);
    if flags.strip_style {
        *tree = strip_presentation_style(value, tree);
    }
    enforce_anchor_soundness_printed(value, tree, flags.sort_keys, None);
}

/// Evaluate a top-level comma on a document with aliases where at least one branch writes through
/// or to an alias-tracked position (`.y[0] = 9, .x`, `.x, .y[0] = 9`, `del(.y[0]), .x`,
/// `.y[0] = 9 | .x, .y`, #8717).
fn eval_alias_comma<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    branches: &[Expr],
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    enum BranchKind {
        WholeWrite,
        PrefixWrite { prefix: Expr, tail: Expr },
        Other,
    }
    enum CommaSlot {
        Ready(Vec<ResultWithComments>),
        FinalRoot,
        FinalRead(Expr),
    }

    let mut kinds = Vec::with_capacity(branches.len());
    let mut raw_targets: Vec<SafeAliasWriteTargets> = Vec::with_capacity(branches.len());
    let mut any_write = false;
    for branch in branches {
        if let Some(targets) = safe_alias_write_targets(branch, groups) {
            any_write = true;
            raw_targets.push(targets);
            kinds.push(BranchKind::WholeWrite);
        } else if let Some((prefix, tail, targets)) = split_safe_alias_write_prefix(branch, groups)
        {
            any_write = true;
            raw_targets.push(targets);
            kinds.push(BranchKind::PrefixWrite { prefix, tail });
        } else {
            raw_targets.push(SafeAliasWriteTargets::empty());
            kinds.push(BranchKind::Other);
        }
    }
    if !any_write {
        return Ok(None);
    }
    let (merged, _) = succinctly::yaml::collect_merge_info(cursor);
    let branch_targets: Vec<SafeAliasWriteTargets> = raw_targets
        .into_iter()
        .map(|t| t.redirect(groups, &merged))
        .collect();

    let can_defer_read = |idx: usize, read_expr: &Expr| -> bool {
        let later_writes = kinds[idx + 1..]
            .iter()
            .any(|k| !matches!(k, BranchKind::Other));
        if !later_writes {
            return false;
        }
        if matches!(strip_parens(read_expr), Expr::Identity) {
            return true;
        }
        let Some(steps) = static_nav_steps(read_expr) else {
            return false;
        };
        let read_owned = steps_to_owned_path(&steps);
        let read_render = redirect_path_through_aliases(&read_owned, groups, &merged, true, true);
        let read_write = redirect_path_through_aliases(&read_owned, groups, &merged, true, false);
        let invalidated = |rp: &[OwnedValue]| {
            branch_targets[idx + 1..].iter().any(|t| {
                t.dels.iter().any(|del| path_invalidated_by_del(rp, del))
                    || t.writes
                        .iter()
                        .any(|w| w.len() < rp.len() && path_starts_with(rp, w))
            })
        };
        !invalidated(&read_render) && (read_write == read_render || !invalidated(&read_write))
    };

    let mut state: Option<(OwnedValue, CommentTree)> = None;
    let mut slots: Vec<CommaSlot> = Vec::with_capacity(branches.len());
    let reports_start = sink.report_count();
    for (idx, (branch, kind)) in branches.iter().zip(&kinds).enumerate() {
        match kind {
            BranchKind::WholeWrite => {
                let mut docs = eval_write_on_state(&state, cursor, branch, sink)?;
                if sink.report_count() != reports_start {
                    return Ok(Some(Vec::new()));
                }
                if docs.len() == 1 {
                    state = Some(docs.remove(0));
                    slots.push(CommaSlot::FinalRoot);
                } else {
                    for (val, tree) in &mut docs {
                        finalize_written_doc(val, tree, flags);
                    }
                    slots.push(CommaSlot::Ready(docs));
                }
            }
            BranchKind::PrefixWrite { prefix, tail } => {
                let mut docs = eval_write_on_state(&state, cursor, prefix, sink)?;
                if sink.report_count() != reports_start {
                    return Ok(Some(Vec::new()));
                }
                let slot = if docs.len() == 1 && can_defer_read(idx, tail) {
                    state = Some(docs.remove(0));
                    CommaSlot::FinalRead(tail.clone())
                } else {
                    if docs.len() == 1 {
                        state = Some(docs[0].clone());
                    }
                    let res = eval_tail_over_docs(docs, tail, sink, flags, reports_start)?;
                    if sink.report_count() != reports_start {
                        return Ok(Some(Vec::new()));
                    }
                    CommaSlot::Ready(res)
                };
                slots.push(slot);
            }
            BranchKind::Other => {
                if can_defer_read(idx, branch) {
                    slots.push(CommaSlot::FinalRead(branch.clone()));
                } else {
                    let res = eval_expr_on_state(&state, cursor, branch, sink, flags)?;
                    if sink.report_count() != reports_start {
                        return Ok(Some(Vec::new()));
                    }
                    slots.push(CommaSlot::Ready(res));
                }
            }
        }
        if sink.halted().is_some() {
            break;
        }
    }

    let mut out = Vec::new();
    for slot in slots {
        match slot {
            CommaSlot::Ready(res) => out.extend(res),
            CommaSlot::FinalRoot => {
                if let Some((mut val, mut tree)) = state.clone() {
                    finalize_written_doc(&mut val, &mut tree, flags);
                    out.push((val, tree));
                }
            }
            CommaSlot::FinalRead(read_expr) => {
                let res = eval_expr_on_state(&state, cursor, &read_expr, sink, flags)?;
                if sink.report_count() != reports_start {
                    return Ok(Some(Vec::new()));
                }
                out.extend(res);
            }
        }
    }
    Ok(Some(out))
}

/// Merge or overwrite `incoming` into `existing` at a repeated key of a constructed object,
/// matching yq's `COLLECT_OBJECT` (`*`): mappings merge recursively, arrays preserve a replaced
/// flow style while taking the incoming elements/anchor, and any other pair overwrites in place.
fn merge_constructed_object_entry(
    existing: &mut OwnedValue,
    existing_tree: &mut CommentTree,
    incoming: OwnedValue,
    incoming_tree: CommentTree,
    need_comments: bool,
) {
    match (existing, incoming) {
        (OwnedValue::Object(dst), OwnedValue::Object(src)) => {
            let mut merged_fields = need_comments.then(|| {
                match std::mem::replace(existing_tree, CommentTree::empty()) {
                    CommentTree::Object(meta, fields, _) => (
                        if incoming_tree.declared_anchor().is_some() {
                            incoming_tree.meta().clone()
                        } else {
                            meta.without_declared_anchor()
                        },
                        *fields,
                    ),
                    _ => (incoming_tree.meta().clone(), IndexMap::new()),
                }
            });
            for (k, v) in src {
                let v_tree = incoming_tree.field(&k).clone();
                if let Some(slot) = dst.get_mut(k.as_str()) {
                    let mut sub_tree = merged_fields
                        .as_ref()
                        .and_then(|(_, fields)| fields.get(&k))
                        .cloned()
                        .unwrap_or_else(CommentTree::empty);
                    merge_constructed_object_entry(slot, &mut sub_tree, v, v_tree, need_comments);
                    if let Some((_, fields)) = &mut merged_fields {
                        fields.insert(k, sub_tree);
                    }
                } else {
                    if let Some((_, fields)) = &mut merged_fields {
                        fields.insert(k.clone(), v_tree);
                    }
                    dst.insert(k, v);
                }
            }
            if let Some((meta, fields)) = merged_fields {
                *existing_tree = CommentTree::object(meta, fields, IndexMap::new());
            }
        }
        (OwnedValue::Array(dst), OwnedValue::Array(src)) => {
            if need_comments {
                let meta = if incoming_tree.meta().style.is_empty()
                    && !existing_tree.meta().style.is_empty()
                {
                    let mut meta = existing_tree.meta().without_declared_anchor();
                    if let Some(anchor) = incoming_tree.declared_anchor() {
                        meta.anchor = Some(AnchorMark::Declares(anchor.to_string()));
                    }
                    meta
                } else {
                    incoming_tree.meta().clone()
                };
                let children = (0..src.len())
                    .map(|i| incoming_tree.at_index(i).clone())
                    .collect();
                *existing_tree = CommentTree::array(meta, children);
            }
            *dst = src;
        }
        (slot, val) => {
            *slot = val;
            if need_comments {
                *existing_tree = incoming_tree;
            }
        }
    }
}

/// Evaluate a literal-key object construction whose entries contain an alias write
/// (`{"v": (.y[0] = 9 | .x)}`, #8717), threading document mutations left to right.
fn eval_alias_object_construction<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    defs: &[PeeledDef<'_>],
    entries: &[jq::ObjectEntry],
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    let Some(literal_entries): Option<Vec<(&str, &Expr)>> = entries
        .iter()
        .map(|e| match &e.key {
            ObjectKey::Literal(k) => Some((k.as_str(), &e.value)),
            _ => None,
        })
        .collect()
    else {
        return Ok(None);
    };
    if !literal_entries.iter().any(|&(_, value)| {
        let wrapped = wrap_func_defs(defs, value.clone());
        safe_alias_write_targets(&wrapped, groups).is_some()
            || has_alias_write_remainder_shape(&wrapped, groups)
    }) {
        return Ok(None);
    }
    let entry_flags = AliasEvalFlags {
        need_comments: flags.need_comments,
        strip_style: false,
        sort_keys: false,
    };
    let mut pairs: Vec<(&str, Vec<ResultWithComments>)> = Vec::with_capacity(literal_entries.len());
    let mut state: Option<(OwnedValue, CommentTree)> = None;
    let reports_start = sink.report_count();
    for (key, value) in literal_entries {
        let wrapped = wrap_func_defs(defs, value.clone());
        let res = if safe_alias_write_targets(&wrapped, groups).is_some() {
            let mut docs = eval_write_on_state(&state, cursor, &wrapped, sink)?;
            if docs.len() == 1 && sink.report_count() == reports_start {
                let (val, tree) = docs.remove(0);
                state = Some((val.clone(), tree.clone()));
                vec![(val, tree)]
            } else {
                docs
            }
        } else if let Some((prefix, tail, _)) = split_safe_alias_write_prefix(&wrapped, groups) {
            let docs = eval_write_on_state(&state, cursor, &prefix, sink)?;
            if sink.report_count() != reports_start {
                return Ok(Some(Vec::new()));
            }
            if docs.len() == 1 {
                state = Some(docs[0].clone());
            }
            eval_tail_over_docs(docs, &tail, sink, entry_flags, reports_start)?
        } else {
            eval_expr_on_state(&state, cursor, &wrapped, sink, entry_flags)?
        };
        if sink.report_count() != reports_start || sink.halted().is_some() {
            return Ok(Some(Vec::new()));
        }
        if res.is_empty() {
            pairs.clear();
            continue;
        }
        pairs.push((key, res));
    }
    if pairs.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let mut rows: Vec<Vec<(&str, ResultWithComments)>> = vec![Vec::with_capacity(pairs.len())];
    for (key, vals) in pairs {
        let mut next = Vec::new();
        for row in &rows {
            for val in &vals {
                let mut copy = row.clone();
                copy.push((key, val.clone()));
                next.push(copy);
            }
        }
        rows = next;
    }
    let out = rows
        .into_iter()
        .map(|row| {
            let mut fields: IndexMap<String, OwnedValue> = IndexMap::with_capacity(row.len());
            let mut trees: IndexMap<String, CommentTree> = IndexMap::new();
            for (key, (val, tree)) in row {
                if let Some(existing) = fields.get_mut(key) {
                    let mut existing_tree =
                        trees.get(key).cloned().unwrap_or_else(CommentTree::empty);
                    merge_constructed_object_entry(
                        existing,
                        &mut existing_tree,
                        val,
                        tree,
                        flags.need_comments,
                    );
                    if flags.need_comments {
                        trees.insert(key.to_string(), existing_tree);
                    }
                } else {
                    fields.insert(key.to_string(), val);
                    if flags.need_comments {
                        trees.insert(key.to_string(), tree);
                    }
                }
            }
            let mut value = OwnedValue::Object(fields.into());
            let mut tree = if flags.need_comments {
                CommentTree::object(NodeMeta::empty(), trees, IndexMap::new())
            } else {
                CommentTree::empty()
            };
            finalize_written_doc(&mut value, &mut tree, flags);
            (value, tree)
        })
        .collect();
    Ok(Some(out))
}

/// Handle the remaining `#8717` shapes where a write through an alias is followed by, wrapped in,
/// or joined beside another stage of the same program:
/// - `as` and `def` wrappers (`. as $r | .y[0] = 9 | .x`, `def f: .y[0] = 9; f | .x`),
/// - commas (`.y[0] = 9, .x`, `.x, .y[0] = 9`, `del(.y[0]), .x`, `.y[0] = 9 | .x, .y`),
/// - constructions (`[.y[0] = 9, .x]`, `[.y[0] = 9 | .x]`, `{"v": (.y[0] = 9 | .x)}`),
/// - a write after a read (`.y[0] = 9 | .x | .[1] = 7`, `del(.y[0]) | .x | .[0] = 7`),
/// - recursive descents after a write (`.y[0] = 9 | ..`, `.y[0] = 9 | [.. | path]`,
///   `.y[0] = 9 | [.. | select(tag == "!!int")]`), plus `del(.y[0]) | [...]` and `sort_keys`.
///
/// Returns `Ok(None)` when `expr` is outside these shapes (including metadata writes and tails
/// reading stream/source-position metadata), leaving evaluation to `evaluate_yaml_cursor_core`.
fn evaluate_alias_write_remainder<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    if count_meta_assigns(expr) > 0
        || !holds_write(expr)
        || split_comment_encoder(expr).is_some_and(|(inner, _)| is_alias_sensitive_assign(&inner))
    {
        return Ok(None);
    }
    let (defs, inner) = peel_and_expand(expr);
    let groups = collect_alias_groups(cursor);

    // 1. `EXPR as $var | BODY`: evaluate `EXPR` against the pre-write document, substitute `$var`
    //    into `BODY` (before re-wrapping outer `def`s so `$var` cannot leak into outer definitions),
    //    and re-enter the document route so `BODY` gets the full alias-write handling.
    if let Some((source, var, body, outer)) = match &*inner {
        Expr::As {
            expr: source,
            var,
            body,
        } => Some((source.as_ref(), var.as_str(), body.as_ref(), None)),
        Expr::YqAsWithOuter(b) => Some((&b.expr, b.var.as_str(), &b.body, Some(&b.outer))),
        _ => None,
    } {
        let wrapped_body = wrap_func_defs(&defs, body.clone());
        let uses_var = jq::walk::any_subexpr(body, &mut |e| matches!(e, Expr::Var(v) if v == var));
        // #8266, #8262: `omit`/`pick` keys inspect bound variables' document node / alias origins
        // (`BindOrigin`), which eager owned-value substitution here would erase.
        if uses_var
            && jq::walk::contains_builtin(body, |b| {
                matches!(b, Builtin::Omit(_) | Builtin::Pick(_))
            })
        {
            return Ok(None);
        }
        let var_in_path_arg = uses_var
            && !holds_write(source)
            && jq::walk::any_subexpr(body, &mut |e| {
                matches!(
                    e,
                    Expr::Builtin(Builtin::SetPath(p, _) | Builtin::DelPaths(p))
                        if jq::walk::any_subexpr(p, &mut |pe| matches!(pe, Expr::Var(v) if v == var))
                )
            });
        // #9445: keep `alias_identity` active when binding an alias or alias-bearing node.
        if uses_var && !var_in_path_arg && answers_hold_an_alias(source, cursor, true) {
            return Ok(None);
        }
        if !has_alias_write_remainder_shape(&wrapped_body, &groups) && !var_in_path_arg {
            return Ok(None);
        }
        let probed_source = if holds_write(source) {
            source.clone()
        } else {
            const PROBE_VAR: &str = "\u{1}alias-as-probe";
            Expr::As {
                expr: Box::new(source.clone()),
                var: PROBE_VAR.to_string(),
                body: Box::new(Expr::Var(PROBE_VAR.to_string())),
            }
        };
        let wrapped_source = wrap_func_defs(&defs, probed_source);
        let reports_start = sink.report_count();
        let bound_vals =
            evaluate_yaml_cursor_in_document(cursor, &wrapped_source, sink, false, false, false)?;
        if sink.report_count() != reports_start || sink.halted().is_some() {
            return Ok(Some(Vec::new()));
        }
        let mut out = Vec::new();
        if bound_vals.is_empty() {
            let sub_body = match outer {
                Some(outer_expr) => jq::substitute_var_expr_yq(body, var, outer_expr),
                None => body.clone(),
            };
            let iter_body = wrap_func_defs(&defs, sub_body);
            let res = evaluate_yaml_cursor_in_document(
                cursor,
                &iter_body,
                sink,
                flags.need_comments,
                flags.strip_style,
                flags.sort_keys,
            )?;
            if sink.report_count() != reports_start {
                return Ok(Some(Vec::new()));
            }
            out.extend(res);
            return Ok(Some(out));
        }
        for (val, _) in bound_vals {
            let sub_body = if uses_var {
                jq::substitute_vars_yq(body, [(var, &val)])
            } else {
                body.clone()
            };
            let iter_body = wrap_func_defs(&defs, sub_body);
            let res = evaluate_yaml_cursor_in_document(
                cursor,
                &iter_body,
                sink,
                flags.need_comments,
                flags.strip_style,
                flags.sort_keys,
            )?;
            if sink.report_count() != reports_start {
                return Ok(Some(Vec::new()));
            }
            out.extend(res);
            if sink.halted().is_some() {
                break;
            }
        }
        return Ok(Some(out));
    }

    // 2. Top-level comma (`.y[0] = 9, .x`, `.x, .y[0] = 9`, `del(.y[0]), .x`, ...).
    if let Some(raw_branches) = top_level_comma_branches(&inner) {
        let branches: Vec<Expr> = raw_branches
            .into_iter()
            .map(|b| {
                let moved =
                    writes_moved_before_navigation(b, true, &|nav| reaches_containers(nav, cursor));
                wrap_func_defs(&defs, moved.unwrap_or_else(|| b.clone()))
            })
            .collect();
        return eval_alias_comma(cursor, &branches, &groups, sink, flags);
    }

    // 3. Array construction (`[.y[0] = 9, .x]`, `[.y[0] = 9 | .x]`, `[.a.p = 2 | .b]`).
    if let Expr::Array(body) = &*inner {
        let wrapped = wrap_func_defs(&defs, (**body).clone());
        if safe_alias_write_targets(&wrapped, &groups).is_some()
            || has_alias_write_remainder_shape(&wrapped, &groups)
            || writes_moved_before_navigation(&wrapped, true, &|_| true).is_some()
        {
            let reports_start = sink.report_count();
            let items =
                evaluate_yaml_cursor_in_document(cursor, &wrapped, sink, false, false, false)?;
            if sink.report_count() != reports_start || sink.halted().is_some() {
                return Ok(Some(Vec::new()));
            }
            let array = OwnedValue::Array(items.into_iter().map(|(v, _)| v).collect());
            return Ok(Some(vec![(array, CommentTree::empty())]));
        }
        return Ok(None);
    }

    // 4. Literal-key object construction (`{"v": (.y[0] = 9 | .x)}`).
    if let Expr::Object(entries) = &*inner {
        let mut entries = entries.clone();
        for entry in &mut entries {
            if let Some(moved) = writes_moved_before_navigation(&entry.value, true, &|nav| {
                reaches_containers(nav, cursor)
            }) {
                entry.value = moved;
            }
        }
        return eval_alias_object_construction(cursor, &defs, &entries, &groups, sink, flags);
    }

    // 5. Pipe with a comma head (`(.y[0] = 9, .x) | length`) or a safe write prefix followed by
    //    any tail (`.y[0] = 9 | .x | .[1] = 7`, `.y[0] = 9 | ..`, `.y[0] = 9 | [.. | path]`,
    //    `def f: .y[0] = 9; f | .x`, `del(.y[0]) | [.x]`, `.a.p = 2 | sort_keys(.) | [.b]`).
    let mut stages = Vec::new();
    flatten_plain_pipe(&inner, &mut stages);
    if stages.len() < 2 {
        return Ok(None);
    }
    if let Some(raw_branches) = top_level_comma_branches(stages[0]) {
        let branches: Vec<Expr> = raw_branches
            .into_iter()
            .map(|b| {
                let moved =
                    writes_moved_before_navigation(b, true, &|nav| reaches_containers(nav, cursor));
                wrap_func_defs(&defs, moved.unwrap_or_else(|| b.clone()))
            })
            .collect();
        let reports_start = sink.report_count();
        if let Some(head_docs) =
            eval_alias_comma(cursor, &branches, &groups, sink, AliasEvalFlags::INNER)?
        {
            if sink.report_count() != reports_start {
                return Ok(Some(Vec::new()));
            }
            let tail = wrap_func_defs(&defs, pipe_of(&stages[1..]));
            return eval_tail_over_docs(head_docs, &tail, sink, flags, reports_start).map(Some);
        }
    }
    for split in (0..stages.len() - 1).rev() {
        if matches!(
            strip_parens(stages[split]),
            Expr::Identity | Expr::Builtin(Builtin::Select(_) | Builtin::Empty)
        ) {
            continue;
        }
        let prefix = wrap_func_defs(&defs, pipe_of(&stages[..=split]));
        if !is_alias_sensitive_assign(&prefix) {
            continue;
        }
        let tail = wrap_func_defs(&defs, pipe_of(&stages[split + 1..]));
        if tail_reads_stream_context(&tail) || condition_has_effect(&prefix) {
            continue;
        }
        let reports_start = sink.report_count();
        let docs = evaluate_yaml_cursor_core(
            cursor,
            &prefix,
            sink,
            true,
            false,
            false,
            CoreRoute::inner(None),
        )?;
        if sink.report_count() != reports_start {
            return Ok(Some(Vec::new()));
        }
        if docs.is_empty() {
            return Ok(None);
        }
        return eval_tail_over_docs(docs, &tail, sink, flags, reports_start).map(Some);
    }
    Ok(None)
}

/// Whether `expr` writes nothing: reads, constructions and operators over them. An allow-list, so
/// what it does not name (a function call, a builtin that is a write underneath) counts as a write.
/// `..` is not named: it walks into the copy an alias holds where yq's stops at the alias, so with
/// the written value shown there a node it matches would be listed twice.
fn only_reads(expr: &Expr) -> bool {
    match expr {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate
        | Expr::Literal(_)
        | Expr::Var(_)
        | Expr::Not
        | Expr::Format(_) => true,
        Expr::Optional(inner)
        | Expr::Paren(inner)
        | Expr::Array(inner)
        | Expr::Negate(inner)
        | Expr::FirstExpr(inner)
        | Expr::LastExpr(inner) => only_reads(inner),
        Expr::Pipe(stages) => stages.iter().all(only_reads),
        Expr::Comma(items) => items.iter().all(only_reads),
        Expr::Object(entries) => entries
            .iter()
            .all(|e| matches!(e.key, ObjectKey::Literal(_)) && only_reads(&e.value)),
        Expr::Arithmetic { left, right, .. } | Expr::Compare { left, right, .. } => {
            only_reads(left) && only_reads(right)
        }
        Expr::And(left, right) | Expr::Or(left, right) | Expr::Alternative(left, right) => {
            only_reads(left) && only_reads(right)
        }
        Expr::As { expr, body, .. } => only_reads(expr) && only_reads(body),
        Expr::YqAsWithOuter(b) => {
            only_reads(&b.expr) && only_reads(&b.body) && only_reads(&b.outer)
        }
        Expr::Builtin(builtin) => match builtin {
            Builtin::Length
            | Builtin::Keys
            | Builtin::KeysUnsorted
            | Builtin::ToEntries
            | Builtin::Tag
            | Builtin::Key
            | Builtin::Line
            | Builtin::Column
            | Builtin::DocumentIndex
            | Builtin::FileIndex
            | Builtin::Filename
            | Builtin::Add
            | Builtin::Min
            | Builtin::Max
            | Builtin::Reverse
            | Builtin::Flatten
            | Builtin::Unique
            | Builtin::Sort
            | Builtin::ToString
            | Builtin::ToNumber
            | Builtin::FromEntries
            | Builtin::ArrayToMap => true,
            Builtin::Pick(f)
            | Builtin::Omit(f)
            | Builtin::WithEntries(f)
            | Builtin::Select(f)
            | Builtin::Map(f)
            | Builtin::SortBy(f)
            | Builtin::UniqueBy(f)
            | Builtin::GroupBy(f)
            | Builtin::Has(f)
            | Builtin::Join(f)
            | Builtin::Split(f)
            | Builtin::Contains(f) => only_reads(f),
            _ => false,
        },
        _ => false,
    }
}

/// `expr` as a write followed by a *static navigation* tail (`.a.b = "y" | .a`), split into the
/// write prefix, the tail, and the [`TreeStep`] path the tail walks (#2706); `None` for any other
/// shape.
///
/// Only a top-level pipe qualifies, and only when the longest tail of stages that
/// [`static_nav_steps`] accepts is non-empty and what remains is itself a presentation-preserving
/// write ([`is_alias_sensitive_assign`]): a tail with no write in front of it is a plain read,
/// which the cursor path already answers with the source's presentation, and a navigation in the
/// *middle* of the pipe (`.a.b = "y" | .a | .f = 2`) stays on today's route.
fn split_trailing_static_nav(expr: &Expr) -> Option<(Expr, Expr, Vec<TreeStep<'_>>)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let split = stages
        .iter()
        .rposition(|stage| static_nav_steps(stage).is_none())?
        + 1;
    if split == stages.len() {
        return None;
    }
    let (head, tail) = stages.split_at(split);
    let prefix = pipe_of(head);
    if !is_alias_sensitive_assign(&prefix) {
        return None;
    }
    let steps = tail
        .iter()
        .map(|stage| static_nav_steps(stage))
        .collect::<Option<Vec<_>>>()?
        .concat();
    Some((prefix, pipe_of(tail), steps))
}

/// Whether `expr` is a document-mutating write stage that rewrites the document in place
/// (excluding `select`/`empty`/`debug`, which can drop outputs or emit side effects).
fn is_plain_write_stage(expr: &Expr) -> bool {
    matches!(
        strip_parens(expr),
        Expr::Assign { .. }
            | Expr::Update { .. }
            | Expr::CompoundAssign { .. }
            | Expr::AlternativeAssign { .. }
            | Expr::MetaAssign { .. }
            | Expr::Builtin(
                Builtin::Del(_)
                    | Builtin::SetPath(..)
                    | Builtin::DelPaths(_)
                    | Builtin::SortKeys(_),
            )
    )
}

/// Index of the last plain write in `stages`'s leading write-and-identity prefix.
fn leading_write_prefix_end(stages: &[&Expr]) -> Option<usize> {
    let mut last_write = None;
    for (i, stage) in stages.iter().enumerate() {
        if is_plain_write_stage(stage) {
            last_write = Some(i);
        } else if !matches!(strip_parens(stage), Expr::Identity) {
            break;
        }
    }
    last_write
}

/// Whether `expr` is an array-collecting pipe stage (`[...]`, `[...][k]`, `[...]?`).
fn is_array_collect_stage(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Array(_) => true,
        Expr::Optional(inner) | Expr::IndexExpr { target: inner, .. } => {
            is_array_collect_stage(inner)
        }
        _ => false,
    }
}

/// Whether `expr` reads stream or source-position metadata that re-indexing a single written
/// document into a fresh YAML buffer would alter.
fn tail_reads_stream_context(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| {
        matches!(
            b,
            Builtin::Line
                | Builtin::Column
                | Builtin::InputLineNumber
                | Builtin::DocumentIndex
                | Builtin::FileIndex
                | Builtin::Filename
                | Builtin::AtOffset(_)
                | Builtin::AtPosition(..)
                | Builtin::EvalExpr(..)
        )
    })
}

/// Split `WRITE_PREFIX | ... | [...] | ...` or `[WRITE_PREFIX | ...] | ...` into its write prefix
/// and array-collecting tail (#9463).
fn split_write_then_collect(expr: &Expr) -> Option<(Expr, Expr)> {
    if is_alias_sensitive_assign(expr) {
        return None;
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let (prefix, tail) = if let Some(split) = leading_write_prefix_end(&stages) {
        let rest = &stages[split + 1..];
        if !rest.iter().any(|stage| is_array_collect_stage(stage)) {
            return None;
        }
        (pipe_of(&stages[..=split]), pipe_of(rest))
    } else {
        let Expr::Array(inner) = strip_parens(*stages.first()?) else {
            return None;
        };
        let mut inner_stages = Vec::new();
        flatten_plain_pipe(inner, &mut inner_stages);
        let split = leading_write_prefix_end(&inner_stages)?;
        let prefix = pipe_of(&inner_stages[..=split]);
        if count_meta_assigns(&prefix) > 0 {
            return None;
        }
        let inner_tail = if split + 1 == inner_stages.len() {
            Expr::Identity
        } else {
            pipe_of(&inner_stages[split + 1..])
        };
        let collected = Expr::Array(Box::new(inner_tail));
        let tail = if stages.len() == 1 {
            collected
        } else {
            let mut parts = Vec::with_capacity(stages.len());
            parts.push(collected);
            parts.extend(stages[1..].iter().copied().cloned());
            Expr::Pipe(parts.into())
        };
        (prefix, tail)
    };
    (!tail_reads_stream_context(&tail) && !condition_has_effect(&prefix)).then_some((prefix, tail))
}

/// Evaluate a write prefix with presentation reconciliation and run its array-collecting tail on
/// the re-indexed written document (#9463).
#[cold]
#[inline(never)]
fn evaluate_write_then_collect<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    let Some((prefix, tail)) = split_write_then_collect(expr) else {
        return Ok(None);
    };
    if !cursor
        .index()
        .may_hold_presentation(cursor.text(), cursor.bp_position())
        && count_meta_assigns(&prefix) == 0
    {
        return Ok(None);
    }
    let reports_start = sink.report_count();
    let docs = evaluate_yaml_cursor_core(
        cursor,
        &prefix,
        sink,
        true,
        false,
        false,
        CoreRoute::inner(None),
    )?;
    if sink.report_count() != reports_start || sink.halted().is_some() {
        return Ok(Some(Vec::new()));
    }
    if docs.len() != 1 {
        return Ok(None);
    }
    eval_tail_over_docs(docs, &tail, sink, flags, reports_start).map(Some)
}

/// `expr` as a *static navigation* followed by a pipeline that holds a write
/// (`.a.b | .c line_comment = "x"`, `.a | .b = 5`), split into the navigation and the rest
/// (#2679, #5286); `None` for any other shape.
///
/// A static navigation (`.a`, `.a.b`, `.[0]`, see [`static_nav_steps`]) answers one node, so the
/// rest of the pipe is the same query run on that node as its own document: it has the
/// presentation tree of the navigated subtree, which is what the write pass needs and the whole
/// document's route cannot give it (`is_alias_sensitive_assign` takes no navigation stage).
/// The rest must itself be a presentation-preserving write.
fn split_leading_static_nav(expr: &Expr) -> Option<(Expr, Expr, Vec<TreeStep<'_>>)> {
    let (nav, rest) = split_leading_nav_then_write(
        expr,
        &|stage| static_nav_steps(stage).is_some_and(|steps| !steps.is_empty()),
        &reads_node_context,
    )?;
    let steps = nav
        .iter()
        .filter_map(|stage| static_nav_steps(stage))
        .flatten()
        .collect();
    Some((pipe_of(&nav), rest, steps))
}

/// Outer synthetic `%key context N` `as` bindings wrapped around a fan-out pipe by `#8491`,
/// returned in outermost-first order beside the inner pipe they bind for.
fn peel_yq_key_context_binds(mut expr: &Expr) -> (Vec<(&str, &Expr)>, &Expr) {
    let mut binds = Vec::new();
    loop {
        match strip_parens(expr) {
            Expr::As {
                expr: source,
                var,
                body,
            } if jq::is_yq_key_context_var(var) => {
                binds.push((var.as_str(), source.as_ref()));
                expr = body;
            }
            _ => return (binds, expr),
        }
    }
}

/// Evaluate outer pure `as` bindings sequentially against `cursor`, returning `None` if any
/// binding fails or does not yield exactly one value (#8491, #8484).
fn eval_pure_as_binds<'a, W: AsRef<[u64]> + Clone>(
    binds: &[(&'a str, &Expr)],
    cursor: YamlCursor<'_, W>,
) -> Option<Vec<(&'a str, OwnedValue)>> {
    let mut values: Vec<(&'a str, OwnedValue)> = Vec::with_capacity(binds.len());
    for &(var, source) in binds {
        // #8963: duplicate variable names in peeled binds can shadow an outer binding with an
        // absent/empty source; bail out to the general evaluator.
        if values.iter().any(|(k, _)| *k == var) {
            return None;
        }
        let source = if values.is_empty() {
            source.clone()
        } else {
            jq::substitute_vars_yq(source, values.iter().map(|(k, v)| (*k, v)))
        };
        const PROBE_VAR: &str = "\u{1}pure-as-probe";
        let probe = Expr::As {
            expr: Box::new(source),
            var: PROBE_VAR.to_string(),
            body: Box::new(Expr::Var(PROBE_VAR.to_string())),
        };
        let mut bound: Option<OwnedValue> = None;
        let mut ok = true;
        let control = eval_each_with_cursor_using::<YqSemantics, _>(&probe, cursor, &mut |res| {
            if bound.is_some() {
                ok = false;
                return false;
            }
            let val = match res {
                GenericResult::OneCursor(c) => generic_to_owned_cursor::<YqSemantics, _>(&c).ok(),
                GenericResult::One(v) => generic_to_owned::<YqSemantics, _>(&v).ok(),
                GenericResult::Owned(v) => Some(v),
                _ => None,
            };
            match val {
                Some(v) => {
                    bound = Some(v);
                    true
                }
                None => {
                    ok = false;
                    false
                }
            }
        });
        if control.is_some() || !ok {
            return None;
        }
        values.push((var, bound?));
    }
    Some(values)
}

/// Evaluate outer synthetic `%key context N` bindings against the document `cursor` and substitute
/// them into `rest` so each navigated node runs the same write with the first node's key context
/// (#8491). Returns `None` if any binding fails or does not yield one value.
fn eval_yq_key_context_binds<W: AsRef<[u64]> + Clone>(
    binds: &[(&str, &Expr)],
    cursor: YamlCursor<'_, W>,
    rest: &Expr,
) -> Option<Expr> {
    if binds.is_empty() {
        return Some(rest.clone());
    }
    let values = eval_pure_as_binds(binds, cursor)?;
    Some(jq::substitute_vars_yq(
        rest,
        values.iter().map(|(k, v)| (*k, v)),
    ))
}

/// Leading filtering navigation split off from a write pipeline (#8244, #8491), together with any
/// outer synthetic `%key context N` bindings that `#8491` wrapped around the pipe.
struct FilteringNavSplit<'a> {
    binds: Vec<(&'a str, &'a Expr)>,
    nav: Expr,
    rest: Expr,
}

/// `expr` as a navigation that may answer several nodes (`.[]`, `..`, `select(c)`, through pipes
/// and commas) followed by a pipeline that holds a write, split into any outer `%key context`
/// bindings, the navigation and the rest (#8244, #8491); `None` for any other shape, and for one
/// [`split_leading_static_nav`] takes.
///
/// Each node the navigation answers is the document the rest runs on, as for a static navigation,
/// so the written node keeps the presentation it has in the source (a flow sequence stays flow).
/// The rest is held to the same rules as there.
fn split_leading_filtering_nav(expr: &Expr) -> Option<FilteringNavSplit<'_>> {
    let (binds, inner) = peel_yq_key_context_binds(expr);
    if split_leading_static_nav(inner).is_some() {
        return None;
    }
    // A `tag` read is the node's own, which its cursor answers wherever the rest runs; the parser
    // copies the navigation's `select(tag == ..)` into the rest after a `..` (#6860).
    let (nav, rest) = split_leading_nav_then_write(
        inner,
        &|stage| {
            !matches!(strip_parens(stage), Expr::Identity) && navigates_and_filters_only(stage)
        },
        &|rest| {
            jq::walk::contains_builtin(rest, |b| {
                !matches!(b, Builtin::Tag) && is_node_context_read(b)
            })
        },
    )?;
    // The rest may run once per node and then again on the route below: it must have no effect of
    // its own to repeat.
    let nav = pipe_of(&nav);
    let repeats = |part: &Expr| condition_has_effect(part) || calls_a_def(part);
    (!repeats(&nav) && !repeats(&rest) && !binds.iter().any(|(_, source)| repeats(source)))
        .then_some(FilteringNavSplit { binds, nav, rest })
}

/// `expr`'s plain-pipe stages split after its leading run of stages `is_nav` accepts, when that
/// run is non-empty and what follows is a presentation-preserving write that reads nothing of its
/// node's place in the document (`reads_context`): the shape [`split_leading_static_nav`] and
/// [`split_leading_filtering_nav`] share.
fn split_leading_nav_then_write<'e>(
    expr: &'e Expr,
    is_nav: &dyn Fn(&Expr) -> bool,
    reads_context: &dyn Fn(&Expr) -> bool,
) -> Option<(Vec<&'e Expr>, Expr)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let lead = stages.iter().take_while(|stage| is_nav(stage)).count();
    if lead == 0 || lead == stages.len() {
        return None;
    }
    let (nav, rest) = stages.split_at(lead);
    let rest = pipe_of(rest);
    if !holds_write(&rest) {
        return None;
    }
    // A metadata write that is not a pipe stage of the rest (inside another write's right side,
    // say) is the refusal's to report, not this route's.
    let mut stages = Vec::new();
    flatten_pipe_stages(&rest, &mut stages);
    if reachable_meta_assigns(&stages) != count_meta_assigns(&rest) {
        return None;
    }
    // What a write reads of the node it is on (`key`, `path`, `parent`, `line`, a comment) is
    // answered from the node's place in the document, which the navigated snapshot has not got.
    if reads_context(&rest) || !is_alias_sensitive_assign(&rest) {
        return None;
    }
    Some((nav.to_vec(), rest))
}

mod seq_writes;
use seq_writes::*;

/// Whether `expr` is `key` (parentheses allowed).
fn is_key_stage(expr: &Expr) -> bool {
    let mut expr = expr;
    while let Expr::Paren(inner) = expr {
        expr = inner;
    }
    matches!(expr, Expr::Builtin(Builtin::Key))
}

/// `expr` as a non-empty static navigation followed by one last stage (parentheses removed),
/// the shape both key-listing routes of #5450 start from; `None` for any other.
fn split_static_nav_then_last(expr: &Expr) -> Option<(Vec<&Expr>, &Expr)> {
    split_last_stage(expr).filter(|(nav, _)| !nav.is_empty() && all_static_nav(nav))
}

/// `expr`'s plain-pipe stages before its last one, and the last one with its parentheses taken
/// off: the split [`split_static_nav_then_last`] and [`split_static_nav_then`] (#6986) share.
fn split_last_stage(expr: &Expr) -> Option<(Vec<&Expr>, &Expr)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let mut last = stages.pop()?;
    while let Expr::Paren(inner) = last {
        last = inner;
    }
    Some((stages, last))
}

/// Whether every one of `stages` is a static navigation of at least one step.
fn all_static_nav(stages: &[&Expr]) -> bool {
    stages
        .iter()
        .all(|stage| static_nav_steps(stage).is_some_and(|steps| !steps.is_empty()))
}

/// `expr` as a *static navigation* followed by `map(key)`, split into the navigation and the
/// `map(key)` (#5450); `None` for any other shape.
///
/// `map(key)` lists the keys *of the navigated node's members*, which are the same on the node run
/// as its own document, so the navigation can be taken with the cursor and the listing run on what
/// it reaches: the key nodes then keep the quoting, `~` spelling and anchor they were written with,
/// which the path-context walk behind the navigation (it holds owned values) does not. `.a | key`
/// and the other reads of the node's own place are not this shape.
fn split_leading_static_nav_map_key(expr: &Expr) -> Option<(Expr, Expr)> {
    let (nav, last) = split_static_nav_then_last(expr)?;
    let Expr::Builtin(Builtin::Map(body)) = last else {
        return None;
    };
    is_key_stage(body).then(|| (pipe_of(&nav), last.clone()))
}

/// `expr` as an optional static navigation, `keys`, and one or more metadata write stages
/// (`keys | . style="flow"`, `.a | keys | .[] style="double" | . style="flow"`), split into
/// `(nav, tail)` (#4913); `None` for any other shape.
fn split_keys_then_meta_writes(expr: &Expr) -> Option<(Option<Expr>, Expr)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let keys_idx = stages
        .iter()
        .position(|stage| matches!(strip_parens(stage), Expr::Builtin(Builtin::KeysUnsorted)))?;
    let (nav, rest) = stages.split_at(keys_idx);
    let tail = &rest[1..];
    if tail.is_empty() {
        return None;
    }
    let mut nav_steps = Vec::new();
    for &stage in nav {
        match strip_parens(stage) {
            Expr::Identity => {}
            _ if static_nav_steps(stage).is_some_and(|steps| !steps.is_empty()) => {
                nav_steps.push(stage);
            }
            _ => return None,
        }
    }
    let mut has_meta = false;
    for stage in tail {
        match strip_parens(stage) {
            Expr::Identity => {}
            Expr::MetaAssign { slot, .. } if *slot != MetaSlot::KeyName => {
                has_meta = true;
            }
            _ => return None,
        }
    }
    if !has_meta {
        return None;
    }
    let nav = (!nav_steps.is_empty()).then(|| pipe_of(&nav_steps));
    Some((nav, pipe_of(tail)))
}

/// A top-level pipe of a construction and trailing identity stages without them (`[.a] | .` is
/// `[.a]`, #5429), or `None` for any other shape. Identity returns its input, so the results are
/// the same values; only the route that prints them changes. The stage before the tail must build a
/// collection (a collect, a mapping construction, or `+` of two), so that a write is never moved into tail position, where
/// #8059 decides it differently.
fn without_identity_tail(expr: &Expr) -> Option<Expr> {
    fn is_identity(stage: &Expr) -> bool {
        match stage {
            Expr::Identity => true,
            Expr::Paren(inner) => is_identity(inner),
            _ => false,
        }
    }
    fn is_construction(stage: &Expr) -> bool {
        match stage {
            Expr::Array(_) | Expr::Object(_) => true,
            Expr::Paren(inner) => is_construction(inner),
            Expr::Arithmetic {
                op: ArithOp::Add,
                left,
                right,
                ..
            } => is_construction(left) && is_construction(right),
            _ => false,
        }
    }
    let Expr::Pipe(stages) = expr else {
        return None;
    };
    let kept = stages.len() - stages.iter().rev().take_while(|s| is_identity(s)).count();
    if kept != 1 || kept == stages.len() || !is_construction(&stages[0]) {
        return None;
    }
    Some(stages[0].clone())
}

/// `NAV | [.[] | key]` as `[NAV | .[] | key]` for a static navigation `NAV` (#5450): the same
/// listing, with the navigation inside the array, where the cursor reaches the key nodes and they
/// keep the quoting, `~` spelling and anchor they were written with (`[.a[] | key]` already does).
/// The walk behind a navigation in front of a path-context read holds owned values, where the key
/// is its text. `None` for any other shape.
fn fold_nav_into_key_array(expr: &Expr) -> Option<Expr> {
    let (nav, last) = split_static_nav_then_last(expr)?;
    let Expr::Array(inner) = last else {
        return None;
    };
    let mut parts = Vec::new();
    flatten_plain_pipe(inner, &mut parts);
    let [Expr::Iterate, key] = parts.as_slice() else {
        return None;
    };
    if !is_key_stage(key) {
        return None;
    }
    let mut folded: Vec<Expr> = nav.iter().map(|stage| (*stage).clone()).collect();
    folded.push(Expr::Iterate);
    folded.push((*key).clone());
    Some(Expr::array(Expr::Pipe(folded.into())))
}

/// Whether `expr` writes anything: an assignment of any kind, a metadata write, `del`,
/// `setpath`, `delpaths` or `sort_keys(f)` (#2679, #5286). A navigation followed by a plain read
/// is answered by the cursor with the source's own presentation and takes no part in this.
fn holds_write(expr: &Expr) -> bool {
    jq::walk::any_subexpr_outside_omit_keys(expr, &mut |e| match e {
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::MetaAssign { .. } => true,
        Expr::Builtin(b) => matches!(
            b,
            Builtin::Del(_) | Builtin::SetPath(..) | Builtin::DelPaths(_) | Builtin::SortKeys(_)
        ),
        _ => false,
    })
}

/// Whether `expr` asks a node about where it sits or what presentation it carries (#2679): its
/// key, path, parent, position, or its comment, style, anchor or tag. A metadata write resolved
/// on a navigated node cannot answer these, so a write behind a navigation that uses one stays
/// refused instead of printing the wrong text.
fn reads_node_context(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, is_node_context_read)
}

/// Whether `b` is one of the reads [`reads_node_context`] looks for.
fn is_node_context_read(b: &Builtin) -> bool {
    matches!(
        b,
        Builtin::Path(_)
            | Builtin::PathNoArg
            | Builtin::IsKey
            | Builtin::Paths
            | Builtin::PathsFilter(_)
            | Builtin::LeafPaths
            | Builtin::Parent
            | Builtin::ParentN(_)
            | Builtin::Key
            | Builtin::Line
            | Builtin::Column
            | Builtin::DocumentIndex
            | Builtin::FileIndex
            | Builtin::Filename
            | Builtin::InputLineNumber
            | Builtin::Tag
            | Builtin::Anchor
            | Builtin::Alias
            | Builtin::Style
            | Builtin::LineComment
            | Builtin::HeadComment
            | Builtin::FootComment
    )
}

/// The node `steps` reach in `value`, with the presentation tree of that node, as a result of
/// navigating to it prints it: a mapping value shows neither the standalone comments above and
/// below it (they print with its key), and a scalar has none of its own either.
/// `None` when the document has no such node.
fn descend_value_and_tree(
    value: &OwnedValue,
    tree: &CommentTree,
    steps: &[TreeStep<'_>],
) -> Option<(OwnedValue, CommentTree)> {
    let node = owned_value_at(value, &meta_path_of(steps))?;
    let mut sub = steps
        .iter()
        .fold(tree, |node, step| match step {
            TreeStep::Key(k) => node.field(k),
            TreeStep::Index(i) => node.at_index(*i),
        })
        .clone();
    if matches!(steps.last(), Some(TreeStep::Key(_))) {
        *sub.meta_mut() = sub.meta().with_head_foot(Vec::new(), Vec::new());
    }
    if !matches!(node, OwnedValue::Object(_) | OwnedValue::Array(_)) {
        // The standalone lines around a scalar belong to its parent; its spelling (`~`) and its
        // own trailing comment stay, for the write to build on (the result drops the style, #852).
        *sub.meta_mut() = sub.meta().with_head_foot(Vec::new(), Vec::new());
    }
    Some((node.clone(), sub))
}

/// `steps` as the owned [`MetaPathStep`] path [`owned_value_at`] walks.
fn meta_path_of(steps: &[TreeStep<'_>]) -> Vec<MetaPathStep> {
    steps
        .iter()
        .map(|step| match step {
            TreeStep::Key(k) => MetaPathStep::Key((*k).to_string()),
            TreeStep::Index(i) => MetaPathStep::Index(*i),
        })
        .collect()
}

/// `steps` as a [`MetaPathStep`] path, if each is a key or an index from the start.
fn meta_path_of_path_steps(steps: &[PathStep]) -> Option<Vec<MetaPathStep>> {
    steps
        .iter()
        .map(|step| match step {
            PathStep::Key(key) => Some(MetaPathStep::Key(key.clone())),
            PathStep::Index(i) => usize::try_from(*i).ok().map(MetaPathStep::Index),
            _ => None,
        })
        .collect()
}

/// [`meta_path_of`], with an index into a mapping of `value` as the key it names there (`.m[3]`), and a key
/// yq reads as an index from the start as that index of a sequence (`.d["1"]`).
fn meta_path_in(value: &OwnedValue, steps: &[TreeStep<'_>]) -> Vec<MetaPathStep> {
    let mut node = Some(value);
    let mut path = meta_path_of(steps);
    for step in &mut path {
        match (node, &*step) {
            (Some(OwnedValue::Object(_)), MetaPathStep::Index(i)) => {
                *step = MetaPathStep::Key(i.to_string());
            }
            (Some(OwnedValue::Array(_)), MetaPathStep::Key(key)) => {
                if let Some(Ok(i)) = jq::yq_parse_int64(key).map(usize::try_from) {
                    *step = MetaPathStep::Index(i);
                }
            }
            _ => {}
        }
        node = node.and_then(|node| owned_value_at(node, std::slice::from_ref(step)));
    }
    path
}

/// [`evaluate_yaml_cursor_core`], except that a write followed by a static navigation
/// (`.a.b = "y" | .a`) keeps the presentation the write did not touch (#2706).
///
/// The core builds its presentation snapshot and reconciles it only for a *whole-document*
/// write, so a trailing navigation used to leave the result with an empty tree: no comment,
/// anchor or style survived. Here the write prefix runs through the core unchanged, and each of
/// its documents is then navigated by the tail's static steps, value and tree together. A path
/// the document lacks falls back to the evaluator the pipe would have fed the stage through (so
/// an absent key is still `null` and a key under a scalar still yields nothing) with the empty
/// tree it had before.
fn evaluate_yaml_cursor<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    need_comments: bool,
    strip_style: bool,
    sort_keys: bool,
) -> Result<Vec<ResultWithComments>> {
    let hoisted = hoist_inner_writes(cursor, expr);
    let expr = hoisted.as_ref().unwrap_or(expr);
    let _tostring_style = jq::tostring_style::enter();
    // #6950: a write materializes the document, and the cursor that answers `document_index` is
    // gone with it; yq stamps the number on the node, so it is carried as the ambient origin's.
    // Only a filter that reads it pays for the number: finding it builds the stream's table of
    // document starts (#4871), which a plain read of a large stream otherwise never needs.
    let _document_scope = jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::DocumentIndex))
        .then(|| {
            cursor
                .document_index()
                .and_then(jq::enter_document_index_scope)
        })
        .flatten();
    // #8020: what this document holds that the owned value reads differently than yq, for a write
    // or `del()` whose target selects or descends: the evaluator's reader-tail rewrite and the
    // cursor resolution below both decline a condition, or a `..`, only where the document can
    // make it answer differently. Only the parts some condition consults are measured, and the
    // spelled-scalar walk reads every value, so a `select(.score < 100)` pays for neither; a part
    // not measured stays assumed present, so a read the count missed refuses rather than deletes.
    let _owned_shape = owned_shape_needs(expr).map(|needs| {
        jq::yq_owned_document::enter(jq::OwnedDocumentShape::measured(
            needs,
            || cursor.index().has_aliases() || succinctly::yaml::may_hold_merge_keys(cursor),
            |bools, nulls| succinctly::yaml::holds_spelled_scalars(cursor, bools, nulls),
        ))
    });
    // #8233: whether `map_values` may read a node yq reads as written, an alias or a merge key.
    let _shared_nodes = reads_map_values(expr).then(|| {
        jq::enter_shared_nodes_scope(
            cursor.index().has_aliases() || succinctly::yaml::may_hold_merge_keys(cursor),
        )
    });
    let _unshared = unshared_document_scope(expr, || {
        !cursor.index().has_aliases()
            && !succinctly::yaml::may_hold_merge_keys(cursor)
            && !tags_a_merge_key(cursor.text())
    });
    let results = evaluate_yaml_cursor_in_document(
        cursor,
        expr,
        sink,
        need_comments,
        strip_style,
        sort_keys,
    )?;
    if results.is_empty() || !dom_may_miss_origins(results.len()) {
        return Ok(results);
    }
    if let Some(local_idx) = cursor.document_index() {
        ensure_dom_origins(cursor, expr, local_idx, results.len());
    }
    Ok(results)
}

/// `expr` with the writes inside its operands moved to the front, which the document keeps (#9447).
fn hoist_inner_writes<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    if !jq::yq_writes_inside::<YqSemantics>(expr) {
        return None;
    }
    let shared = cursor.index().has_aliases() || succinctly::yaml::may_hold_merge_keys(cursor);
    if shared && !aliases_expand_within_bounds(&cursor) {
        return None;
    }
    let groups = collect_alias_groups(cursor);
    // An aliased construction keeps #8717's route, which also keeps its anchors and style.
    let (_, inner) = peel_and_expand(expr);
    if cursor.index().has_aliases()
        && matches!(&*inner, Expr::Object(_) | Expr::Array(_))
        && has_alias_write_remainder_shape(expr, &groups)
    {
        return None;
    }
    let doc = generic_to_owned_cursor::<YqSemantics, _>(&cursor).ok()?;
    let _shared_nodes = shared.then(|| {
        let (merged, merged_mappings) = succinctly::yaml::collect_merge_info(cursor);
        alias_identity::enter(
            alias_identity::AliasTable::from_groups(groups)
                .with_merged(merged)
                .with_merged_mappings(merged_mappings)
                .with_pristine(doc.clone()),
        )
    });
    jq::yq_hoist_inner_writes::<YqSemantics>(expr, &doc)
}

/// Whether `expr` calls `map_values` (#8233).
fn reads_map_values(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::MapValues(_)))
}

/// [`jq::enter_yq_unshared_document_scope`] where `expr` reads it (#9131), for input that `unshared`
/// says has no alias and no merge key. A document that `expr` itself reads or decodes may have them.
fn unshared_document_scope(
    expr: &Expr,
    unshared: impl FnOnce() -> bool,
) -> Option<jq::YqUnsharedDocumentScope> {
    jq::yq_dels_by_metadata(expr).then(|| {
        let reads_another = jq::walk::contains_builtin(expr, |b| {
            matches!(
                b,
                Builtin::Load(..)
                    | Builtin::FromYaml
                    | Builtin::EvalExpr(..)
                    | Builtin::EnvObject(_)
            )
        });
        jq::enter_yq_unshared_document_scope(!reads_another && unshared())
    })
}

/// Whether the bytes of every source rule out an alias and a merge key.
fn sources_share_no_node(sources: &[GatheredSource]) -> bool {
    !sources.iter().any(|(bytes, ..)| {
        bytes.contains(&b'*') || bytes.contains(&b'<') || tags_a_merge_key(bytes)
    })
}

/// Whether `text` may hold a key tagged `!!merge`, a merge key whatever it is called: yq's `.[]`
/// passes it over.
fn tags_a_merge_key(text: &[u8]) -> bool {
    const TAG: &[u8] = b"!!merge";
    text.contains(&b'!') && text.windows(TAG.len()).any(|at| at == TAG)
}

/// [`jq::enter_shared_nodes_scope`] for an `--eval-all` list read from `sources` (#8233): a byte
/// scan, as `eval_all_documents_with_trees` makes, for an alias and for the `<` a merge key spells.
fn eval_all_shared_nodes_scope(
    expr: &Expr,
    sources: &[GatheredSource],
) -> Option<jq::SharedNodesScope> {
    reads_map_values(expr).then(|| jq::enter_shared_nodes_scope(!sources_share_no_node(sources)))
}

/// Which parts of the document's [`jq::OwnedDocumentShape`] a write or `del()` in `expr` can
/// consult (#8020): the parts the `select` and `if` conditions of its target read
/// ([`jq::yq_condition_shape_needs`]), and the alias half for a `..` there. Only a target the shape
/// is asked about counts: one with a node reader or a deriving stage (`.[] | select(. == "x") |
/// line`, `tostring`), or one that selects by node metadata, `eval` or a `def` call, which the
/// cursor resolution takes. `None` for a program with none, or whose such targets consult neither
/// part, which then measures nothing: `(.[] | select(.x > 1)).y = 1` pays for no walk.
fn owned_shape_needs(expr: &Expr) -> Option<jq::OwnedDocumentShape> {
    fn asks_about_shape(target: &Expr) -> bool {
        jq::walk::uses_cursor_metadata_builtins(target)
            || jq::walk::any_subexpr(target, &mut |e| {
                matches!(
                    e,
                    Expr::Builtin(
                        Builtin::Tag
                            | Builtin::Type
                            | Builtin::PathNoArg
                            | Builtin::IsKey
                            | Builtin::Key
                            | Builtin::ToString
                            | Builtin::Length
                            | Builtin::ToJson
                            | Builtin::EvalExpr(..)
                            | Builtin::Load(..)
                    ) | Expr::Not
                        | Expr::Format(_)
                        | Expr::FuncCall { .. }
                        | Expr::DefCall { .. }
                ) || matches!(e, Expr::Builtin(b) if is_node_metadata_slot(b))
            })
    }
    let mut needs = jq::OwnedDocumentShape {
        aliases_or_merge_keys: false,
        spelled_bools: false,
        spelled_nulls: false,
    };
    let mut add = |target: &Expr, always_measure: bool| {
        if !always_measure && !asks_about_shape(target) {
            return;
        }
        jq::walk::any_subexpr(target, &mut |e| {
            match e {
                Expr::Builtin(Builtin::Select(cond)) | Expr::If { cond, .. } => {
                    let more = jq::yq_condition_shape_needs(cond);
                    needs.aliases_or_merge_keys |= more.aliases_or_merge_keys;
                    needs.spelled_bools |= more.spelled_bools;
                    needs.spelled_nulls |= more.spelled_nulls;
                }
                Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys => {
                    needs.aliases_or_merge_keys = true;
                }
                _ => {}
            }
            false
        });
    };
    jq::walk::any_subexpr(expr, &mut |e| {
        match e {
            // #8728 / #8824: `yq_del_walk_admitted` checks `yq_condition_reads_differently_on_owned`
            // on every `select(...)` inside `del()`, so measure any shape part those conditions
            // consult (still returning `None` with zero document walk when none do).
            Expr::Builtin(Builtin::Del(target)) => add(target, true),
            Expr::Assign { path: target, .. }
            | Expr::Update { path: target, .. }
            | Expr::CompoundAssign { path: target, .. }
            | Expr::AlternativeAssign { path: target, .. }
            | Expr::MetaAssign { target, .. } => add(target, false),
            _ => {}
        }
        false
    });
    (needs.aliases_or_merge_keys || needs.spelled_bools || needs.spelled_nulls).then_some(needs)
}

/// [`evaluate_yaml_cursor`] inside the document scope it installs.
fn evaluate_yaml_cursor_in_document<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    need_comments: bool,
    strip_style: bool,
    sort_keys: bool,
) -> Result<Vec<ResultWithComments>> {
    // #7025: `--debug-node-info` prints a description of each result's node instead of the node.
    if node_info::enabled() {
        return node_info::evaluate(cursor, expr, sink);
    }
    if let Some(resolved) = resolve_metadata_write_targets(cursor, expr) {
        return evaluate_yaml_cursor_in_document(
            cursor,
            &resolved,
            sink,
            need_comments,
            strip_style,
            sort_keys,
        );
    }
    if let Some(resolved) = resolve_fold_write_targets(cursor, expr) {
        return evaluate_yaml_cursor_in_document(
            cursor,
            &resolved,
            sink,
            need_comments,
            strip_style,
            sort_keys,
        );
    }
    // #6877: a reorder of a flow-style sequence, answered through its write form so the node keeps
    // the flow style and the comments yq keeps when it reorders it in place.
    if need_comments {
        if let Some(written) = reorder_read_as_write(cursor, expr) {
            let results = evaluate_yaml_cursor_in_document(
                cursor,
                &written,
                sink,
                need_comments,
                strip_style,
                sort_keys,
            )?;
            // `reorder_read_as_write` turns a read (`reverse`, `unique`) into an update
            // (`. |= ...`), which keeps the document root where `reverse`/`unique` detaches
            // (#9474): clear the rewritten query's origins so `ensure_dom_origins` reads the
            // original `expr`'s.
            if dom_reads_origins(cursor.document_index()) {
                clear_last_dom_origins();
            }
            return Ok(results);
        }
    }
    // The key nodes of a mapping behind a static navigation (`.a | map(key)`, #5450): the listing
    // on the navigated node, run as the document it is, so each key keeps its presentation.
    // (`.a | [.[] | key]` is folded into `[.a[] | key]` once, where the program is built.)
    if let Some((nav, listing)) = split_leading_static_nav_map_key(expr) {
        if let GenericResult::OneCursor(navigated) =
            eval_with_cursor_using::<YqSemantics, _>(&nav, cursor)
        {
            if matches!(navigated.value(), YamlValue::Mapping(m) if !m.is_empty()) {
                return evaluate_yaml_cursor_core(
                    navigated,
                    &listing,
                    sink,
                    need_comments,
                    strip_style,
                    sort_keys,
                    CoreRoute::printed(None),
                );
            }
        }
    }
    // #4913: `keys` (optionally behind a static navigation) followed by metadata writes such as
    // `keys | . style="flow"`: evaluate `expr` authoritatively first so `keys` validation (e.g.
    // malformed `{,}` / `[,]`), target errors (`keys | .b style="flow"`,
    // `keys | (error("boom")) style="flow"`), and out-of-bounds target padding
    // (`keys | .[2] style="double"`) run identically to the evaluator, then overlay the key-node
    // presentation from the target cursor and apply the resolved metadata writes.
    if let Some((nav, tail)) = split_keys_then_meta_writes(expr)
        .filter(|(_, tail)| need_comments || writes_tag(tail) || writes_explode(tail))
    {
        let auth_value = match eval_with_cursor_using::<YqSemantics, _>(expr, cursor) {
            GenericResult::Owned(value) => value,
            GenericResult::Error(e) | GenericResult::Partial(_, jq::Control::Error(e)) => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                return Ok(Vec::new());
            }
            GenericResult::None => return Ok(Vec::new()),
            _ => {
                return evaluate_yaml_cursor_core(
                    cursor,
                    expr,
                    sink,
                    need_comments,
                    strip_style,
                    sort_keys,
                    CoreRoute::printed(None),
                );
            }
        };
        if reads_node_context(&tail) {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "metadata assignment after `keys` is not supported when it reads node context \
                     (`style`, `tag`, `anchor`, `key`, `path`, `line`, or a comment) (#4913)",
                ),
                &no_location(),
            );
            return Ok(Vec::new());
        }
        let target = match &nav {
            None => Some(cursor),
            Some(nav) => match eval_with_cursor_using::<YqSemantics, _>(nav, cursor) {
                GenericResult::OneCursor(navigated) => Some(navigated),
                _ => None,
            },
        };
        if let Some((keys_value, mut tree)) =
            target.and_then(|node| reshape_presentation::node_keys_pair(&node))
        {
            let mut value = auth_value;
            // Keep each key's typed/spelled YAML node (`~` as `Null`, `0x1f` as `NumberLiteral`,
            // etc.) where `eval_meta_assign` left it untouched, while preserving any out-of-bounds
            // `null` padding added to the array (`keys | .[2] style="double"`) or inside a complex
            // key.
            if let (OwnedValue::Array(auth_items), OwnedValue::Array(key_items)) =
                (&mut value, &keys_value)
            {
                for (auth_item, key_item) in auth_items.iter_mut().zip(key_items.iter()) {
                    if !matches!(key_item, OwnedValue::Array(_) | OwnedValue::Object(_))
                        || *auth_item == *key_item
                    {
                        *auth_item = key_item.clone();
                    }
                }
            }
            let Some(writes) = resolve_meta_assign_writes(
                &tail,
                &keys_value,
                || {
                    cursor.index().has_aliases()
                        || cursor.index().has_explicit_tags()
                        || succinctly::yaml::may_hold_merge_keys(cursor)
                },
                Some(&tree),
                sink,
            ) else {
                return Ok(Vec::new());
            };
            let keep_merge_tree = !succinctly::yaml::merge_anchor_to_spec()
                && succinctly::yaml::may_hold_merge_keys(cursor);
            if let Err(refusal) =
                apply_meta_assign_writes(&writes, &mut value, &mut tree, keep_merge_tree)
            {
                sink.report(DiagStyle::Yq, &refusal, &no_location());
                return Ok(Vec::new());
            }
            if need_comments {
                defer_held_line_comments(&value, &mut tree, strip_style);
            }
            if strip_style {
                tree = strip_presentation_style(&value, &tree);
            }
            if need_comments && (cursor.index().has_aliases() || writes_alias(&tail)) {
                enforce_anchor_soundness_printed(&mut value, &mut tree, sort_keys, None);
            }
            return Ok(vec![(value, tree)]);
        }
        return Ok(vec![(auth_value, CommentTree::empty())]);
    }
    let staged_flags = AliasEvalFlags {
        need_comments,
        strip_style,
        sort_keys,
    };
    if let Some(results) = evaluate_staged_metadata_write(cursor, expr, sink, staged_flags)? {
        return Ok(results);
    }
    if let Some(results) = evaluate_map_meta_assign(cursor, expr, sink, staged_flags)? {
        return Ok(results);
    }
    // #8484, #8485: `-o props`/`-o xml` appends a comment-aware encoder to the filter; when the
    // inner expression is a leading slice or collected sequence followed by a write or reshape,
    // evaluate it with comments and encode each result from its presentation tree (as
    // `evaluate_yaml_cursor_core` does for whole-document writes, #7156).
    if let Some((inner, encoder)) = split_comment_encoder(expr) {
        let flags = AliasEvalFlags {
            need_comments: true,
            strip_style,
            sort_keys,
        };
        let seq_results = if split_leading_seq_then_write(&inner).is_some() {
            evaluate_leading_seq_then_write(cursor, &inner, sink, flags, false)?
        } else if split_leading_seq_then_reshape(&inner).is_some() {
            evaluate_leading_seq_then_reshape(cursor, &inner, sink, flags, false)?
        } else {
            None
        };
        if let Some(results) = seq_results {
            let mut encoded = Vec::with_capacity(results.len());
            for (value, tree) in results {
                match jq::format_yq_encoder_from_tree(encoder, &value, &tree, Some(&cursor)) {
                    Ok(text) => {
                        encoded.push((OwnedValue::String(text.into()), CommentTree::empty()));
                    }
                    Err(e) => {
                        sink.report(DiagStyle::Yq, &e, &no_location());
                        break;
                    }
                }
            }
            return Ok(encoded);
        }
    }
    // A write behind a static navigation (#2679 for a metadata write, #5286 for any other) is the
    // write on the navigated node, run as the document it is: only when the node is there to be
    // navigated to. The presentation
    // it starts from is the parent walk's own, which holds what only the walk can see (a comment
    // after a sequence item's `-`), not a snapshot taken from the node alone.
    //
    // Not in a document with an alias in it: the navigated node can hold an alias whose anchor
    // lies outside it, or be one, and yq prints those as `*name` (unreadable on its own), which
    // this route cannot reproduce or soundly resolve (ADR-0018 orders refusing first).
    if (need_comments || writes_tag(expr)) && !cursor.index().has_aliases() {
        if let Some((nav, rest, steps)) = split_leading_static_nav(expr) {
            if let GenericResult::OneCursor(navigated) =
                eval_with_cursor_using::<YqSemantics, _>(&nav, cursor)
            {
                // A sequence item may carry a comment after its `-`, which the walk of the
                // sequence holds and the item's own cursor does not: snapshot from the document
                // and slice. Any other node is its own snapshot.
                let pristine = if navigated.dash_wrapper_comment().is_some() {
                    let whole =
                        to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor));
                    let Some(whole) = sink.materialize(DiagStyle::Yq, whole, &no_location()) else {
                        return Ok(Vec::new());
                    };
                    // A spelled key (#7999) is the key or the slot the document has there.
                    let steps = static_nav_steps_in(&nav, Some(&whole.0)).unwrap_or(steps);
                    descend_value_and_tree(&whole.0, &whole.1, &steps).map(Some)
                } else {
                    Some(None)
                };
                if let Some(pristine) = pristine {
                    return evaluate_yaml_cursor_core(
                        navigated,
                        &rest,
                        sink,
                        need_comments,
                        strip_style,
                        sort_keys,
                        CoreRoute::printed(pristine),
                    );
                }
            }
        }
        // #8244: the same for a navigation that answers nodes by iterating or selecting
        // (`.[] | .x = 1`, `..|select(tag == "!!seq") | .[0] = 9`): the rest runs on each node it
        // answers, as the document that node is ([`filtering_nav_route`] says when). A run that
        // reports anything (`.x = 1` on a sequence) is dropped for the route below, which reports
        // it as it always has: yq prints none of the outputs before the failure.
        if FILTERING_NAV_ROUTE_OPEN.with(Cell::get) {
            if let Some((rest, navigated)) = filtering_nav_route(cursor, expr) {
                let mut scratch = ErrorSink::silent();
                let mut out = Vec::with_capacity(navigated.len());
                for node in navigated {
                    out.extend(evaluate_yaml_cursor_core(
                        node,
                        &rest,
                        &mut scratch,
                        need_comments,
                        strip_style,
                        sort_keys,
                        CoreRoute::printed(None),
                    )?);
                    if scratch.report_count() != 0 {
                        break;
                    }
                }
                if scratch.report_count() == 0 {
                    return Ok(out);
                }
            }
        }
    }
    // #8484: a slice (`.a[1:]`, `.a[$i:]`) or collected sequence (`[.a[]]`, `[.a[1:][]]`,
    // `[.a[1], .a[2]]`) piped into a presentation-preserving write reconciles the write against
    // the element nodes' presentation tree (with or without aliases in the document; anchor
    // soundness drops any `*name` whose `&name` is absent or whose value diverged).
    if need_comments || writes_tag(expr) {
        if let Some(results) = evaluate_leading_seq_then_write(
            cursor,
            expr,
            sink,
            AliasEvalFlags {
                need_comments,
                strip_style,
                sort_keys,
            },
            true,
        )? {
            return Ok(results);
        }
    }
    // #8485: a slice or collected sequence piped into `reverse`, `sort`, `sort_by`, or a second
    // slice (optionally followed by `.[]` or navigation such as `.[0]`, `.[-1]`, `.[0].p`) replays
    // element presentation by index while verifying exact value agreement and anchor soundness.
    if need_comments {
        if let Some(results) = evaluate_leading_seq_then_reshape(
            cursor,
            expr,
            sink,
            AliasEvalFlags {
                need_comments,
                strip_style,
                sort_keys,
            },
            true,
        )? {
            return Ok(results);
        }
    }
    // #9102: `parent` after a write behind a navigation reads the document with every write in it.
    if let Some(split) = (!cursor.index().has_aliases())
        .then(|| split_write_then_parent(expr))
        .flatten()
    {
        let reports_start = sink.report_count();
        let target = split.target(cursor, sink)?;
        if sink.report_count() != reports_start || sink.halted().is_some() {
            return Ok(Vec::new());
        }
        if let Some(target) = target {
            let (write, tail) = split.around(target);
            let flags = AliasEvalFlags {
                need_comments,
                strip_style,
                sort_keys,
            };
            let docs = eval_write_on_state(&None, cursor, &write, sink)?;
            if sink.report_count() != reports_start || sink.halted().is_some() {
                return Ok(Vec::new());
            }
            let results = eval_tail_over_docs(docs, &tail, sink, flags, reports_start)?;
            if dom_reads_origins(cursor.document_index()) {
                clear_last_dom_origins();
            }
            return Ok(results);
        }
    }
    // #9384: a write behind another write and a navigation, made on the document, where it reaches
    // every alias of the node.
    if cursor.index().has_aliases() {
        if let Some(moved) =
            writes_moved_before_navigation(expr, leads_to_several_aliases(expr, cursor), &|nav| {
                reaches_containers(nav, cursor)
            })
        {
            return evaluate_yaml_cursor_in_document(
                cursor,
                &moved,
                sink,
                need_comments,
                strip_style,
                sort_keys,
            );
        }
    }
    // Also for output with no comments on a document with aliases or default-mode `<<` keys: the
    // write runs on its own, so it goes through the aliases / default `explode` expansion and the
    // navigation reads what it left (#8717, #8740).
    let split = if need_comments
        || cursor.index().has_aliases()
        || (!succinctly::yaml::merge_anchor_to_spec()
            && succinctly::yaml::may_hold_merge_keys(cursor))
        || jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::Keys | Builtin::KeysUnsorted))
    {
        split_trailing_static_nav(expr).filter(|(prefix, _, _)| {
            if !cursor.index().has_aliases() {
                return true;
            }
            let mut head_stages = Vec::new();
            flatten_plain_pipe(prefix, &mut head_stages);
            !head_stages.last().is_some_and(|last| {
                matches!(strip_parens(last), Expr::Builtin(Builtin::Select(_)))
                    && !tail_reads_stream_context(last)
            })
        })
    } else {
        None
    };
    let Some((prefix, nav, steps)) = split else {
        if cursor.index().has_aliases() && !is_alias_sensitive_assign(expr) {
            let flags = AliasEvalFlags {
                need_comments,
                strip_style,
                sort_keys,
            };
            if let Some(results) = evaluate_alias_write_remainder(cursor, expr, sink, flags)? {
                if dom_reads_origins(cursor.document_index()) {
                    clear_last_dom_origins();
                }
                return Ok(results);
            }
        }
        if need_comments {
            let flags = AliasEvalFlags {
                need_comments,
                strip_style,
                sort_keys,
            };
            if let Some(results) = evaluate_write_then_collect(cursor, expr, sink, flags)? {
                if dom_reads_origins(cursor.document_index()) {
                    clear_last_dom_origins();
                }
                return Ok(results);
            }
        }
        return evaluate_yaml_cursor_core(
            cursor,
            expr,
            sink,
            need_comments,
            strip_style,
            sort_keys,
            CoreRoute::printed(None),
        );
    };
    let has_aliases = cursor.index().has_aliases();
    // The held comments are placed in each navigated node below, which is what is printed.
    let docs = evaluate_yaml_cursor_core(
        cursor,
        &prefix,
        sink,
        need_comments,
        strip_style,
        sort_keys,
        CoreRoute::inner(None),
    )?;
    let path = meta_path_of(&steps);
    let spelled = jq::walk::any_subexpr(&nav, &mut |e| e.spelled_int_bracket().is_some());
    let mut out = Vec::with_capacity(docs.len());
    for (value, tree) in docs {
        // A spelled key (#7999) is the key or the slot this document has there.
        let resolved = spelled
            .then(|| static_nav_steps_in(&nav, Some(&value)))
            .flatten();
        let resolved_path = resolved.as_deref().map(meta_path_of);
        let steps = resolved.as_deref().unwrap_or(&steps);
        let path = resolved_path.as_deref().unwrap_or(&path);
        // #9498: a static read that steps through a multi-source `<<` merge in default mode reads
        // the last source on a live cursor where `value` holds the first (rendered) source.
        if !succinctly::yaml::merge_anchor_to_spec() && nav_crosses_multi_merge(&tree, steps) {
            let flags = AliasEvalFlags {
                need_comments,
                strip_style,
                sort_keys,
            };
            out.extend(eval_with_reindexed_doc(
                &value,
                &tree,
                &nav,
                sink,
                ReindexEval::Document(flags),
            )?);
            continue;
        }
        // A path the written document has is answered by walking it, without the serialize and
        // re-index pass the evaluator costs; a path it lacks (`null` for an absent key, nothing
        // for a key under a scalar, ...) is the evaluator's to answer, with no tree to attach.
        let navigated: Vec<(OwnedValue, CommentTree)> = match owned_value_at(&value, path) {
            Some(node) => {
                let sub = steps.iter().fold(&tree, |node, step| match step {
                    TreeStep::Key(k) => node.field(k),
                    TreeStep::Index(i) => node.at_index(*i),
                });
                vec![(node.clone(), sub.clone())]
            }
            None => evaluate_input(&value, &nav, sink)?
                .into_iter()
                .map(|nv| (nv, CommentTree::empty()))
                .collect(),
        };
        for (mut nv, mut sub) in navigated {
            // A standalone comment above or below a mapping value is printed with its *key*, so
            // reading the value on its own (`.a.f`) shows neither, as yq does; a sequence item
            // keeps its own.
            if matches!(steps.last(), Some(TreeStep::Key(_))) {
                *sub.meta_mut() = sub.meta().with_head_foot(Vec::new(), Vec::new());
            }
            // A navigated-away scalar keeps only its own trailing comment (#852) and validated
            // spelling (#8770): no style, no anchor, and none of the standalone head/foot comments
            // around it when `--unwrapScalar=true`.
            if !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst) {
                unwrap_bare_scalar_tree(&nv, &mut sub, false);
            }
            defer_held_line_comments(&nv, &mut sub, strip_style);
            if has_aliases {
                if need_comments {
                    enforce_anchor_soundness_printed(&mut nv, &mut sub, sort_keys, None);
                } else {
                    enforce_anchor_soundness(&nv, &mut sub, sort_keys);
                }
            }
            out.push((nv, sub));
        }
    }
    Ok(out)
}

thread_local! {
    /// Whether the node-by-node route of #8244 may answer the documents of the current run: one
    /// run takes it for every document or for none ([`close_filtering_nav_route_unless_all`]).
    static FILTERING_NAV_ROUTE_OPEN: Cell<bool> = const { Cell::new(true) };
}

/// Keeps [`FILTERING_NAV_ROUTE_OPEN`] as one run of documents set it, and opens it again when the
/// run ends.
struct FilteringNavRouteScope;

impl Drop for FilteringNavRouteScope {
    fn drop(&mut self) {
        FILTERING_NAV_ROUTE_OPEN.with(|open| open.set(true));
    }
}

/// Close the node-by-node route of #8244 for this run of documents unless it answers each of them
/// (`documents`, the ones the run evaluates): a run that mixed it with the whole-document route
/// would print some documents as yq does and the others as before, which `-i` would write. Only a
/// program of that shape pays for the check.
fn close_filtering_nav_route_unless_all<'a, W: AsRef<[u64]> + Clone + 'a>(
    expr: &Expr,
    need_comments: bool,
    documents: impl IntoIterator<Item = YamlCursor<'a, W>>,
) -> FilteringNavRouteScope {
    let open = split_leading_filtering_nav(expr).is_none()
        || documents.into_iter().all(|document| {
            let program = program_for_document(document, expr, need_comments);
            (need_comments || writes_tag(&program))
                && filtering_nav_route(document, &program).is_some()
        });
    FILTERING_NAV_ROUTE_OPEN.with(|cell| cell.set(open));
    FilteringNavRouteScope
}

/// `expr` as [`evaluate_yaml_cursor_in_document`] runs it on `document`, after the rewrites it makes
/// first (a write target resolved on the cursor, a reorder answered as a write), so the run's
/// check sees the program each document's check sees.
fn program_for_document<W: AsRef<[u64]> + Clone>(
    document: YamlCursor<'_, W>,
    expr: &Expr,
    need_comments: bool,
) -> Expr {
    let mut program = expr.clone();
    loop {
        if let Some(resolved) = resolve_metadata_write_targets(document, &program) {
            program = resolved; // patchcov: coverage tolerate-line reason="unreachable today: only a program split_leading_filtering_nav takes gets here, and the resolution rewrites a write that is the program or its first stage, never one behind a leading navigation; kept so the run judges what each document runs if that changes"
        } else if let Some(resolved) = resolve_fold_write_targets(document, &program) {
            program = resolved; // patchcov: coverage tolerate-line reason="unreachable today: only a program split_leading_filtering_nav takes gets here, and the resolution rewrites a write that is the program or its first stage, never one behind a leading navigation; kept so the run judges what each document runs if that changes"
        } else if let Some(written) = need_comments
            .then(|| reorder_read_as_write(document, &program))
            .flatten()
        {
            program = written; // patchcov: coverage tolerate-line reason="unreachable today: a reorder read is a static navigation and a read with no write, which split_leading_filtering_nav never takes; kept so the run judges what each document runs if that changes"
        } else {
            return program;
        }
    }
}

/// The rest of `expr` after its iterating or selecting navigation, and the nodes that navigation
/// answers on `cursor`, when the node-by-node route of #8244 answers this document: the shape
/// [`split_leading_filtering_nav`] takes, on a document with no alias, with every node
/// [`navigated_nodes`] accepts, and with no right side that reads the node it writes into
/// ([`writes_only_closed_values`]).
fn filtering_nav_route<'a, W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'a, W>,
    expr: &Expr,
) -> Option<(Expr, Vec<YamlCursor<'a, W>>)> {
    if cursor.index().has_aliases() {
        return None;
    }
    let FilteringNavSplit { binds, nav, rest } = split_leading_filtering_nav(expr)?;
    if !writes_only_closed_values(&rest) {
        return None;
    }
    let nodes = navigated_nodes(&nav, cursor)?;
    let rest = eval_yq_key_context_binds(&binds, cursor, &rest)?;
    Some((rest, nodes))
}

/// Whether every value `rest` assigns is a closed literal (`.x = 1`, `.y += 2`, `.x |= 3`,
/// `.c line_comment = "n"`): a right side such as `.` reads the node the write goes into, which yq
/// has already changed in place when it reads it (`.w = .` nests the written node in itself), and
/// a computed one (`|= tostring`) prints its answer as the whole-document route does, so both are
/// left to that route. So is a `del` whose target is not a static path (`del(.[] | select(..))`).
///
/// Nor a write that the whole-document route answers differently from a write on the node alone:
/// one that replaces the node itself (`. = 5`, `. |= ...`, `del(.)`), whose new node would keep
/// the comments above the old one; an `alias` write; a `head_comment`, `foot_comment` or
/// `comments` write; and a `tag` write beside a value write (`.x = "1" | .x tag = "!!int"`), which
/// yq applies to the value written. Those keep their earlier answer or refusal.
fn writes_only_closed_values(rest: &Expr) -> bool {
    let mut value_writes = false;
    let declined = jq::walk::any_subexpr(rest, &mut |e| match e {
        Expr::Assign { path, value }
        | Expr::CompoundAssign { path, value, .. }
        | Expr::AlternativeAssign { path, value } => {
            value_writes = true;
            !is_closed_literal(value) || is_the_node(path)
        }
        Expr::Update { path, filter } => {
            value_writes = true;
            !is_closed_literal(filter) || is_the_node(path)
        }
        Expr::Builtin(Builtin::Del(path)) => {
            value_writes = true;
            is_the_node(path) || static_nav_steps(path).is_none()
        }
        Expr::Builtin(Builtin::SetPath(..) | Builtin::DelPaths(_)) => true,
        Expr::MetaAssign { value, .. } => !is_closed_literal(value),
        _ => false,
    });
    !(declined
        || writes_alias(rest)
        || writes_head_foot_or_comments(rest)
        || (value_writes && writes_tag(rest)))
}

/// Whether a write's target is the node it runs on (`.`, `(.)`, `.?`).
fn is_the_node(path: &Expr) -> bool {
    match strip_parens(path) {
        Expr::Identity => true,
        Expr::Optional(inner) => is_the_node(inner),
        _ => false,
    }
}

/// The nodes `nav` answers on `cursor`, each a node of the document that carries its own
/// presentation (#8244); `None` when an answer is anything else (a computed value, the document
/// itself, a sequence item with a comment after its `-`, which the parent walk holds, a node with
/// a comment above it, a tagged or anchored scalar), when there
/// is none, when the navigation raises, or when
/// one answer is another or lies inside another (`..` answers a mapping and its members): yq
/// writes the nodes in place, so the outer answer prints what the writes on the inner ones did,
/// which a write run on each node alone cannot show.
fn navigated_nodes<'a, W: AsRef<[u64]> + Clone>(
    nav: &Expr,
    cursor: YamlCursor<'a, W>,
) -> Option<Vec<YamlCursor<'a, W>>> {
    let mut nodes = Vec::new();
    let mut nodes_only = true;
    let control = eval_each_with_cursor_using::<YqSemantics, _>(nav, cursor, &mut |result| {
        match result {
            // The streaming evaluator hands over one output at a time.
            GenericResult::OneCursor(one) => nodes.push(one),
            _ => nodes_only = false,
        }
        nodes_only
    });
    // No node at all, or the document itself (`select(c) | ...`), is the whole document's route:
    // a metadata write over an empty list still reads its right side there (#8164), and a
    // selection of the document answers which document it is (#2705).
    let whole = cursor.bp_position();
    if control.is_some()
        || !nodes_only
        || nodes.is_empty()
        || nodes.iter().any(|node| node.bp_position() == whole)
    {
        return None;
    }
    let mut seen = std::collections::HashSet::with_capacity(nodes.len());
    if !nodes.iter().all(|node| seen.insert(node.bp_position())) {
        return None;
    }
    let nested = |node: &YamlCursor<'a, W>| {
        std::iter::successors(node.parent(), YamlCursor::parent)
            .any(|above| seen.contains(&above.bp_position()))
    };
    // A node with comments above it, which the run on the node alone prints and yq does not when
    // the write rebuilds the node, and a tagged or anchored scalar, which a write into it replaces.
    let carries_its_own = |node: &YamlCursor<'a, W>| {
        node.head_comment_raw().next().is_some()
            || (!node.is_container() && (node.explicit_tag().is_some() || node.anchor().is_some()))
    };
    nodes
        .iter()
        .all(|node| {
            node.dash_wrapper_comment().is_none() && !nested(node) && !carries_its_own(node)
        })
        .then_some(nodes)
}

/// Whether `expr` writes below a node it navigates to first, and that node holds an alias, so that
/// the write can reach a node the result shows more than once (#9321). An answer that is no node of
/// the document says nothing about its aliases, and counts as holding one.
fn navigated_write_may_share<W: AsRef<[u64]> + Clone>(
    expr: &Expr,
    cursor: YamlCursor<'_, W>,
) -> bool {
    let include_self = jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::RecursiveDescent
                | Expr::RecursiveDescentWithKeys
                | Expr::Builtin(
                    Builtin::Recurse
                        | Builtin::RecurseDown
                        | Builtin::RecurseF(_)
                        | Builtin::RecurseCond(..)
                )
        )
    });
    alias_identity::navigated_alias_write(expr)
        .is_some_and(|nav| answers_hold_an_alias(nav, cursor, include_self))
}

/// Whether `expr` starts by navigating to several nodes of the document (`.svcs[] | .env.X += 1`)
/// and one of them holds an alias, so a write on one can show in another (#9384).
fn leads_to_several_aliases<W: AsRef<[u64]> + Clone>(
    expr: &Expr,
    cursor: YamlCursor<'_, W>,
) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let lead = stages
        .iter()
        .take_while(|stage| is_one_navigation(stage))
        .count();
    let nav = &stages[..lead];
    nav.iter().any(|stage| iterates(stage))
        && holds_write(expr)
        && answers_hold_an_alias(&pipe_of(nav), cursor, false)
}

/// Whether a node `nav` answers on `cursor` holds an alias; an answer that is no node of the
/// document counts as holding one.
fn answers_hold_an_alias<W: AsRef<[u64]> + Clone>(
    nav: &Expr,
    cursor: YamlCursor<'_, W>,
    include_self: bool,
) -> bool {
    let mut shares = false;
    // A navigation that raises answers nothing here, and raises again when the filter runs.
    let _ = eval_each_with_cursor_using::<YqSemantics, _>(nav, cursor, &mut |result| {
        shares |= match result {
            GenericResult::OneCursor(node) => {
                let target = node.resolve_alias_target_cursor().unwrap_or(node);
                (include_self && target.bp_position() != node.bp_position()) || target.holds_alias()
            }
            GenericResult::Owned(v) if include_self => {
                matches!(v, OwnedValue::Object(_) | OwnedValue::Array(_))
            }
            _ => !include_self,
        };
        !shares
    });
    shares
}

/// Whether every node `nav` answers on `cursor` is a mapping or a sequence of the document, and
/// there is one (#9384).
fn reaches_containers<W: AsRef<[u64]> + Clone>(nav: &Expr, cursor: YamlCursor<'_, W>) -> bool {
    let mut any = false;
    let mut all = true;
    let ran = eval_each_with_cursor_using::<YqSemantics, _>(nav, cursor, &mut |result| {
        any = true;
        all &= match result {
            GenericResult::OneCursor(node) => matches!(
                node.resolve_alias_target_cursor().unwrap_or(node).value(),
                YamlValue::Mapping(_) | YamlValue::Sequence(_)
            ),
            _ => false,
        };
        all
    });
    ran.is_none() && any && all
}

/// Whether writing out every alias of the document stays within a few times its own size, or
/// within a size that is small anyway (#9321).
///
/// [`alias_identity`] needs the document as owned values, where each alias is a copy. The filters
/// that ask here print only a part of it, which can be small where the whole is too large for
/// memory (25 nodes that each name the last one twice), so past this they run without it.
fn aliases_expand_within_bounds<W: AsRef<[u64]> + Clone>(cursor: &YamlCursor<'_, W>) -> bool {
    const SMALL: usize = 1 << 20;
    let index = cursor.index();
    index.expanded_len() <= index.bp().len().saturating_mul(8).saturating_add(SMALL)
}

/// `expr` with each write that follows a navigation made from where the navigation starts:
/// `.n = 2 | .svcs | .a.env.X = 9` as `.n = 2 | .svcs.a.env.X = 9 | .svcs` (#9384).
///
/// yq's writes change the nodes of one document, so the two are the same filter there. Ours
/// continues on a copy of the node navigated to, which lost the alias table: with the write made on
/// the document, every alias of the node it reaches follows. `None` when there is nothing to move.
///
/// `leading` also moves a write below a navigation that no write comes before (`.svcs | .a.p = 9`),
/// for a caller that reads the document after it.
///
/// A `del` moves only where `reaches` says the path to its node, from where `expr` starts, leads to
/// mappings and sequences: below a missing key yq's `.zz | del(.[0])` is `[]`, which a `del(.zz[0])`
/// made on the document does not give.
fn writes_moved_before_navigation(
    expr: &Expr,
    leading: bool,
    reaches: &dyn Fn(&Expr) -> bool,
) -> Option<Expr> {
    if !holds_write(expr) || count_meta_assigns(expr) > 0 {
        return None;
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let mut stages: Vec<Expr> = stages.into_iter().cloned().collect();
    let mut written = leading;
    let mut moved = false;
    let mut at = 0;
    while at < stages.len() {
        let run = stages[at..]
            .iter()
            .take_while(|stage| is_one_navigation(stage))
            .count();
        if run == 0 || !written {
            written |= holds_write(&stages[at]);
            at += 1;
            continue;
        }
        let nav = stages[at..at + run].to_vec();
        // The path from where `expr` starts: the navigations before, past writes that keep it.
        let may_del = || {
            let before = &stages[..at];
            before
                .iter()
                .all(|stage| is_one_navigation(stage) || keeps_position(stage))
                && reaches(&pipe_of(
                    &before
                        .iter()
                        .filter(|stage| is_one_navigation(stage))
                        .chain(&stages[at..at + run])
                        .collect::<Vec<_>>(),
                ))
        };
        let writes: Vec<Expr> = stages[at + run..]
            .iter()
            .map_while(|stage| write_below_navigation(stage, &nav, &may_del))
            .collect();
        if writes.is_empty() {
            at += run;
            continue;
        }
        moved = true;
        let read_from = at + writes.len();
        stages.splice(at..read_from + run, writes.into_iter().chain(nav));
        // What follows the navigation is no write that moves, so the scan goes on behind it.
        at = read_from + run;
    }
    moved.then(|| Expr::Pipe(stages.into_iter().collect()))
}

/// Whether `stage` is a write that answers its own input (`.a = 1`, `del(.b)`), so what follows
/// stands where it does.
fn keeps_position(stage: &Expr) -> bool {
    matches!(
        strip_parens(stage),
        Expr::Assign { .. }
            | Expr::CompoundAssign { .. }
            | Expr::AlternativeAssign { .. }
            | Expr::Update { .. }
            | Expr::Builtin(Builtin::Del(_))
    )
}

/// Whether `stage` steps to a member of the node before it (`.a`, `.[-1]`), or to each (`.[]`).
fn is_one_navigation(stage: &Expr) -> bool {
    match strip_parens(stage) {
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => true,
        Expr::Optional(inner) => is_one_navigation(inner),
        _ => false,
    }
}

/// Whether the navigation `stage` leads to each member of a node (`.[]`, `.[]?`).
fn iterates(stage: &Expr) -> bool {
    match strip_parens(stage) {
        Expr::Iterate => true,
        Expr::Optional(inner) => iterates(inner),
        _ => false,
    }
}

/// The write `stage` makes on the node `nav` leads to, as a write from where `nav` starts
/// ([`writes_moved_before_navigation`]). `None` for any other stage, and for a write
///
/// - to the node itself (`.a | . = 5`), which replaces it rather than writing below it;
/// - whose right side or target writes as well;
/// - whose right side reads the node, where `nav` leads to several;
/// - that deletes, unless `may_del` says `nav` reaches mappings and sequences.
fn write_below_navigation(stage: &Expr, nav: &[Expr], may_del: &dyn Fn() -> bool) -> Option<Expr> {
    let below = |path: &Expr| {
        let mut steps = Vec::new();
        flatten_plain_pipe(path, &mut steps);
        Expr::Pipe(nav.iter().chain(steps).cloned().collect())
    };
    let target =
        |path: &Expr| (!is_the_node(path) && !holds_write(path)).then(|| Box::new(below(path)));
    let right_side = |value: &Expr| {
        if is_closed_literal(value) {
            return Some(Box::new(value.clone()));
        }
        (!nav.iter().any(iterates) && !holds_write(value)).then(|| Box::new(below(value)))
    };
    Some(match strip_parens(stage) {
        Expr::Assign { path, value } => Expr::Assign {
            path: target(path)?,
            value: right_side(value)?,
        },
        Expr::CompoundAssign { op, path, value } => Expr::CompoundAssign {
            op: *op,
            path: target(path)?,
            value: right_side(value)?,
        },
        Expr::AlternativeAssign { path, value } => Expr::AlternativeAssign {
            path: target(path)?,
            value: right_side(value)?,
        },
        Expr::Update { path, filter } => Expr::Update {
            path: target(path)?,
            filter: filter.clone(),
        },
        Expr::Builtin(Builtin::Del(path)) if may_del() => {
            Expr::Builtin(Builtin::Del(target(path)?))
        }
        _ => return None,
    })
}

/// The branches of a query that is itself a `,`, flattened through parentheses and nested commas
/// (`.x, (.y, .z)` is three), or `None` for any other query (#4856).
///
/// A comma is associative, so the outputs are the same in the same order, but each branch is then
/// a query of its own and can answer a node of the document (which carries comments, style and
/// anchors) or a computed value (which carries none) without the one erasing the other.
fn top_level_comma_branches(expr: &Expr) -> Option<Vec<&Expr>> {
    fn unwrap(mut expr: &Expr) -> &Expr {
        while let Expr::Paren(inner) = expr {
            expr = inner;
        }
        expr
    }
    fn flatten<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match unwrap(expr) {
            Expr::Comma(branches) => {
                for branch in branches {
                    flatten(branch, out);
                }
            }
            other => out.push(other),
        }
    }
    let Expr::Comma(branches) = unwrap(expr) else {
        return None;
    };
    let mut out = Vec::with_capacity(branches.len());
    for branch in branches {
        flatten(branch, &mut out);
    }
    Some(out)
}

/// The largest document a `pick` or an `omit` replays the presentation of (#5003, #6906). The
/// replay converts the whole document with its comments, where the plain route reads only what is
/// picked: on a 10 MB document that was 2.7x the time and 3x the memory for the same output. Past
/// this size they print their result without the comments and styles of the nodes they kept, as
/// they did before.
const PICK_REPLAY_MAX_BYTES: usize = 1 << 20;

/// The program and the encoder stage `run_yq` appended to it, if that is how `expr` ends and the encoder
/// writes comments (`-o xml`, `-o lua`, #7156) or prints a node's own text (`-o shell`, `-o ini`, #7204).
fn split_comment_encoder(expr: &Expr) -> Option<(Expr, &YqOutputEncoder)> {
    let Expr::Pipe(stages) = expr else {
        return None;
    };
    let (last, prefix) = stages.split_last()?;
    let Expr::Format(FormatType::YqOutput(encoder)) = last else {
        return None;
    };
    if !jq::yq_encoder_writes_comments(encoder) && !jq::yq_encoder_reads_spelling(encoder) {
        return None;
    }
    let inner = match prefix {
        [only] => only.clone(),
        _ => Expr::Pipe(prefix.to_vec().into()),
    };
    Some((inner, encoder))
}

/// The program and YAML encoder stage (`to_yaml`, `to_yaml(N)`, `@yaml`, or `tostring`) `expr`
/// ends with, with its resolved indent width and whether it keeps a trailing line break (#6933).
fn split_yaml_encoder(expr: &Expr) -> Option<(Expr, usize, bool)> {
    let Expr::Pipe(stages) = expr else {
        return None;
    };
    let (last, prefix) = stages.split_last()?;
    let (indent, trailing_newline) = match last {
        Expr::Format(FormatType::Yaml) => (2, true),
        Expr::Format(FormatType::YqYaml(n)) => (jq::stream::yq_encoder_indent_width(*n), true),
        Expr::Builtin(Builtin::ToString) => (jq::presentation_src::tostring_indent(), false),
        _ => return None,
    };
    let inner = match prefix {
        [only] => only.clone(),
        _ => Expr::Pipe(prefix.to_vec().into()),
    };
    Some((inner, indent, trailing_newline))
}

/// Extracts `(NAV, explode(.))` when `expr` is a non-empty static navigation followed by
/// `explode(.)` or `explode(..)` (#6933).
fn split_static_nav_explode(expr: &Expr) -> Option<(Expr, &Expr)> {
    let (nav, last) = split_static_nav_then_last(expr)?;
    matches!(
        last,
        Expr::MetaAssign {
            slot: MetaSlot::Explode,
            target,
            ..
        } if matches!(strip_parens(target), Expr::RecursiveDescent)
    )
    .then(|| (pipe_of(&nav), last))
}

/// The `evaluate_yaml_cursor_in_document` expression to run for the prefix `inner` of a YAML
/// encoder when it needs the document's presentation tree (#6933).
fn yaml_encoder_doc_expr<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    inner: &Expr,
) -> Option<Expr> {
    if let Some(written) = reorder_read_as_write(cursor, inner) {
        return Some(written);
    }
    if is_alias_sensitive_assign(inner) || split_trailing_static_nav(inner).is_some() {
        return Some(inner.clone());
    }
    if cursor.index().has_aliases() {
        let (nav, explode) = split_static_nav_explode(inner)?;
        return matches!(
            eval_with_cursor_using::<YqSemantics, _>(&nav, cursor),
            GenericResult::OneCursor(_)
        )
        .then(|| Expr::Pipe(vec![explode.clone(), nav].into()));
    }
    let (nav, _, _) = split_leading_static_nav(inner)?;
    matches!(
        eval_with_cursor_using::<YqSemantics, _>(&nav, cursor),
        GenericResult::OneCursor(_)
    )
    .then(|| inner.clone())
}

/// The single `\(expr)` slot of a yq string interpolation when it runs against the live cursor
/// to keep source style (#6933).
fn single_interpolation_slot<'e, W: AsRef<[u64]> + Clone>(
    expr: &'e Expr,
    cursor: YamlCursor<'_, W>,
) -> Option<&'e Expr> {
    let Expr::StringInterpolation(parts) = expr else {
        return None;
    };
    let [succinctly::jq::StringPart::Expr(slot)] = parts.as_slice() else {
        return None;
    };
    match slot.as_ref() {
        Expr::Pipe(stages)
            if matches!(
                stages.as_slice(),
                [
                    Expr::Array(_) | Expr::Object(_),
                    Expr::Builtin(Builtin::ToString)
                ]
            ) =>
        {
            Some(slot.as_ref())
        }
        other => split_yaml_encoder(other)
            .and_then(|(inner, _, _)| yaml_encoder_doc_expr(cursor, &inner))
            .map(|_| other),
    }
}

/// Returns `preamble` with explicit `---` marker lines stripped when `no_doc` is true (#4086).
fn preamble_for_output(preamble: &str, no_doc: bool) -> String {
    if no_doc {
        preamble
            .split_inclusive('\n')
            .filter(|line| line.trim_end_matches(['\n', '\r', ' ', '\t']) != "---")
            .collect()
    } else {
        preamble.to_string()
    }
}

/// Renders a YAML container with its presentation tree for `to_yaml`, `@yaml` or `tostring`
/// (#6933).
fn format_yaml_value_from_tree(
    value: &OwnedValue,
    tree: &CommentTree,
    indent: usize,
    trailing_newline: bool,
) -> String {
    debug_assert!(matches!(
        value,
        OwnedValue::Array(_) | OwnedValue::Object(_)
    ));
    let needs_style = jq::tostring_style::carried_by(value);
    // #8909: a collection holding a dangling alias writes its value so `from_yaml` can read it
    // back (ADR-0018 rule 4(a)); a bare root alias keeps `*name` as in yq.
    let needs_anchor = tree.alias_name().is_none() && holds_alias_mark(tree);
    let adjusted_tree = if needs_style || needs_anchor {
        let mut cloned = tree.clone();
        if needs_style {
            apply_tostring_styles(value, None, &mut cloned);
        }
        if needs_anchor {
            enforce_anchor_soundness(value, &mut cloned, false);
        }
        Some(cloned)
    } else {
        None
    };
    let tree = adjusted_tree.as_ref().unwrap_or(tree);
    let config = OutputConfig {
        indent_str: " ".repeat(indent),
        ..OutputConfig::read_back_probe(false)
    };
    let mut text = emit_yaml_value(value, tree, &config, "", false);
    let anchor = tree.declared_anchor();
    let tag = block_container_tag(value, tree);
    text = match (anchor, tag.as_deref()) {
        (None, None) => text,
        (Some(anchor), None) if is_flow_safe(value, tree) => format!("&{anchor} {text}"),
        _ => format!("{}\n{text}", block_header(anchor, tag.as_deref())),
    };
    let head = prepend_head_comment_lines(String::new(), tree.meta().head_comment(), "");
    if !head.is_empty() {
        text = format!("{head}{text}");
    }
    if let Some(preamble) = tree.meta().preamble() {
        let leading =
            preamble_for_output(preamble, NO_DOC.load(std::sync::atomic::Ordering::SeqCst));
        text = format!("{leading}{text}");
    }
    text = if is_flow_safe(value, tree) {
        with_trailing_comment(text, &trailing_comment_suffix(tree, ""))
    } else {
        append_own_comment_line(text, tree.own(), "")
    };
    let root_foot = if tree.meta().foot_comment().is_empty() {
        tree.meta().value_foot()
    } else {
        tree.meta().foot_comment()
    };
    text = append_foot_comment_lines(text, root_foot, "").0;
    if trailing_newline {
        text.push('\n');
    } else if text.ends_with('\n') {
        text.pop();
    }
    text
}

/// Runs `f` with `formatter` active when `enabled` is true (#6933).
#[inline]
fn run_with_yaml_fmt<R>(
    enabled: bool,
    formatter: &impl Fn(&OwnedValue, Option<(usize, bool)>) -> Option<String>,
    f: impl FnOnce() -> R,
) -> R {
    if enabled {
        jq::presentation_src::with_yaml_formatter(formatter, f)
    } else {
        f()
    }
}

/// What the caller of [`evaluate_yaml_cursor_core`] does with its results, grouped so the function
/// stays within clippy's argument limits (as [`FallbackStreamState`] does).
struct CoreRoute {
    /// The document's own snapshot, when the query runs on a node inside it.
    pristine_override: Option<(OwnedValue, CommentTree)>,
    /// The results are printed as YAML documents, whole: a line comment yq's YAML encoder holds is
    /// placed on a later line of the same document (#7230). Not for a result another encoder writes,
    /// or one the caller navigates into before printing it, which places its own.
    places_held_comments: bool,
    /// The caller encodes each result with a non-YAML output encoder (`format_yq_encoder_from_tree`)
    /// rather than the YAML printer, so a bare scalar result keeps its replayed presentation tree
    /// (for example `-o=kyaml` printing `# h` on `to_entries | .[0].key`, #9489) instead of skipping
    /// the replay or unwrapping the tree as YAML bare scalars do.
    keeps_scalar_tree: bool,
}

impl CoreRoute {
    /// Results printed as YAML documents.
    fn printed(pristine_override: Option<(OwnedValue, CommentTree)>) -> Self {
        Self {
            pristine_override,
            places_held_comments: true,
            keeps_scalar_tree: false,
        }
    }

    /// Results the caller navigates into or only inspects.
    fn inner(pristine_override: Option<(OwnedValue, CommentTree)>) -> Self {
        Self {
            pristine_override,
            places_held_comments: false,
            keeps_scalar_tree: false,
        }
    }

    /// Results the caller encodes with a comment- or spelling-aware output encoder (#9489).
    fn for_encoder(pristine_override: Option<(OwnedValue, CommentTree)>) -> Self {
        Self {
            pristine_override,
            places_held_comments: false,
            keeps_scalar_tree: true,
        }
    }
}

/// Evaluate a jq expression directly on a YAML cursor.
///
/// This uses the generic evaluator to preserve position metadata (line/column).
/// Each result carries its parallel [`CommentTree`] (issue #710/#739) —
/// real for `OneCursor`/`ManyCursor` (still-live cursor); for every other
/// result (an already-materialized/computed value with no cursor of its
/// own) it's [`reconcile_presentation`]'s output against the pristine
/// document when `expr` is a shape-preserving write
/// ([`is_alias_sensitive_assign`]) and the caller wants comments at all
/// (`need_comments`). Supported pure reshapes instead get a traced side-tree
/// (#3615); other computed values get [`CommentTree::empty`]. See
/// [`CommentTree`]'s own doc comment for the provenance boundary.
fn evaluate_yaml_cursor_core<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    need_comments: bool,
    strip_style: bool,
    sort_keys: bool,
    route: CoreRoute,
) -> Result<Vec<ResultWithComments>> {
    let _tostring_style = jq::tostring_style::enter();
    let CoreRoute {
        pristine_override,
        mut places_held_comments,
        mut keeps_scalar_tree,
    } = route;
    let check_json_ints = places_held_comments && JSON_OUTPUT_MODE.with(core::cell::Cell::get);
    if places_held_comments && SPLIT_NODES.with(|s| s.borrow().as_ref().is_some_and(|(_, e, _)| *e))
    {
        places_held_comments = false;
        keeps_scalar_tree = true;
    }
    // #7156: `-o xml` writes the comments of the node it is given, and a write or a built value holds
    // them in its presentation tree and not on a cursor. So the filter runs without its encoder, with
    // comments, and each result is encoded with the tree it came with.
    // A plain read is not taken here: the encoder reads its comments off the cursor, which keeps a
    // detail the tree does not (the line break a blank line leaves under a head comment).
    if let Some((inner, encoder)) = split_comment_encoder(expr).filter(|(inner, encoder)| {
        pristine_override.is_none()
            && (is_alias_sensitive_assign(inner)
                || reshape_presentation::needed(inner)
                || reshape_presentation::navigation_construction(inner)
                // #8629: a `reverse`, `unique` or `unique_by` of the document's own sequence keeps
                // the header `-o=props` writes, as `sort` does. The other encoders that write
                // comments are not taken here: they read what they print off the cursor.
                || (matches!(encoder, YqOutputEncoder::Props { .. })
                    && matches!(split_reorder_read(inner), Some((None, _)))))
    }) {
        let results = evaluate_yaml_cursor_core(
            cursor,
            &inner,
            sink,
            true,
            strip_style,
            sort_keys,
            CoreRoute::for_encoder(pristine_override),
        )?;
        let mut encoded = Vec::with_capacity(results.len());
        for (value, tree) in results {
            match jq::format_yq_encoder_from_tree(encoder, &value, &tree, Some(&cursor)) {
                Ok(text) => encoded.push((OwnedValue::String(text.into()), CommentTree::empty())),
                // The results before the one the encoder refuses are printed (#6923).
                Err(e) => {
                    sink.report(DiagStyle::Yq, &e, &no_location());
                    break;
                }
            }
        }
        return Ok(encoded);
    }
    // #6933: a reshape, flow-sequence reorder, write, or `explode(.)` piped into `to_yaml`,
    // `@yaml` or `tostring` evaluates its prefix with comments so style, comments and anchors
    // survive encoding.
    let mut allow_nav_meta_fallthrough = false;
    if let Some((inner, indent, trailing_newline)) = split_yaml_encoder(expr)
        .filter(|_| !cursor.index().is_json_sourced() && pristine_override.is_none())
    {
        let doc_expr = yaml_encoder_doc_expr(cursor, &inner);
        if doc_expr.is_some()
            || reshape_presentation::needed(&inner)
            || matches!(split_reorder_read(&inner), Some((None, _)))
        {
            let run_expr = doc_expr.as_ref().unwrap_or(&inner);
            let reports_before = sink.report_count();
            let results = if doc_expr.is_some() {
                let out = evaluate_yaml_cursor_in_document(
                    cursor, run_expr, sink, true, false, sort_keys,
                )?;
                clear_last_dom_origins();
                out
            } else {
                evaluate_yaml_cursor_core(
                    cursor,
                    run_expr,
                    sink,
                    true,
                    false,
                    sort_keys,
                    CoreRoute::for_encoder(None),
                )?
            };
            if sink.report_count() > reports_before {
                return Ok(Vec::new());
            }
            if results
                .iter()
                .all(|(v, _)| matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_)))
            {
                let scalar_tree = || {
                    if !trailing_newline
                        && !strip_style
                        && (keeps_scalar_tree
                            || WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst))
                    {
                        CommentTree::leaf(NodeMeta::empty().with_style("double"))
                    } else {
                        CommentTree::empty()
                    }
                };
                return Ok(results
                    .into_iter()
                    .map(|(v, tree)| {
                        let text = format_yaml_value_from_tree(&v, &tree, indent, trailing_newline);
                        let mut s = jq::SharableString::from(text);
                        if !trailing_newline {
                            jq::tostring_style::mark(&mut s);
                        }
                        (OwnedValue::String(s), scalar_tree())
                    })
                    .collect());
            }
            // Non-container results from `NAV | explode(.)` or scalar metadata writes fall
            // through to value encoding without triggering `#2679` on the outer encoder pipe.
            allow_nav_meta_fallthrough = doc_expr.is_some();
        } else {
            allow_nav_meta_fallthrough = split_static_nav_explode(&inner).is_some();
        }
    } else if let Some(slot) = single_interpolation_slot(expr, cursor)
        .filter(|_| !cursor.index().is_json_sourced() && pristine_override.is_none())
    {
        let reports_before = sink.report_count();
        let results = evaluate_yaml_cursor_core(
            cursor,
            slot,
            sink,
            need_comments,
            strip_style,
            sort_keys,
            CoreRoute::for_encoder(None),
        )?;
        if results.is_empty() && sink.report_count() == reports_before && sink.halted().is_none() {
            return Ok(vec![(OwnedValue::String("".into()), CommentTree::empty())]);
        }
        return Ok(results
            .into_iter()
            .take(1)
            .map(|(v, _)| (v, CommentTree::empty()))
            .collect());
    }
    // Snapshot alias-sync context from the pristine document *before*
    // evaluation, only when it could possibly matter (#711): an
    // assignment-family expression against a document that actually has
    // aliases. Everything else (JSON, plain reads, alias-free YAML) pays
    // nothing beyond this one bool check.
    // A decode failure anywhere in this function is an uncaught error like
    // any other (#1247): report it and yield no documents, exactly as the
    // `GenericResult::Error` arm below does.
    let has_aliases = cursor.index().has_aliases();
    // #1982 (code review): cursor-aware, not `generic_to_owned::<YqSemantics, _>(&cursor.value())`
    // -- the same "real cursor in scope but discarded" shape as the two sites
    // this PR fixed, so a tag-forced value's own pristine snapshot doesn't
    // silently resolve to the untagged type. Verified inert in practice today
    // (every alias-sensitive-assign scenario tried matched the oracle either
    // way, since #1351's `alias_identity` live-mirroring already produces a
    // correct value before this snapshot's own comparison runs) -- fixed
    // anyway since it costs nothing and closes the same gap defensively.
    let alias_sensitive = is_alias_sensitive_assign(expr);
    // #5469: resolve `keys` writes (`.c |= keys`, `. |= keys`, `.c = (.c | keys)`,
    // `.d = (.c | keys)`, ...) directly from the live YAML cursor so `<<` merge keys and
    // non-string keys survive and each key keeps its node presentation on write-back.
    let (rewritten_keys_expr, keys_write_overlays) = if alias_sensitive {
        match reshape_presentation::resolve_keys_writes(expr, &cursor, has_aliases) {
            Some((rewritten, overlays)) => (Some(rewritten), overlays),
            None => (None, Vec::new()),
        }
    } else {
        (None, Vec::new())
    };
    let expr = rewritten_keys_expr.as_ref().unwrap_or(expr);
    let before_reads = has_aliases && !alias_sensitive && writes_before_reads(expr);
    let branching_alias_write = has_aliases
        && !alias_sensitive
        && !before_reads
        && (alias_identity::is_branching_alias_write(expr)
            || navigated_write_may_share(expr, cursor)
            || alias_identity::copied_or_bound_alias_write(expr)
                .is_some_and(|src| src.is_none_or(|s| answers_hold_an_alias(s, cursor, true))))
        && aliases_expand_within_bounds(&cursor);
    let alias_ctx = match (has_aliases
        && (alias_sensitive || before_reads || branching_alias_write))
        .then(|| generic_to_owned_cursor::<YqSemantics, _>(&cursor))
    {
        Some(pristine) => {
            let Some(pristine) = sink.materialize(DiagStyle::Yq, pristine, &no_location()) else {
                return Ok(Vec::new());
            };
            let (merged, merged_mappings) = succinctly::yaml::collect_merge_info(cursor);
            Some((
                pristine,
                collect_alias_groups(cursor),
                merged,
                merged_mappings,
            ))
        }
        None => None,
    };
    // The passes below compare a result with the document path by path, so they run only where the
    // result is the document; the evaluator's own redirect (further down) needs no such thing.
    let alias_sync_ctx = alias_ctx.as_ref().filter(|_| alias_sensitive);

    // Snapshot the pristine presentation tree *before* evaluation too
    // (#739, ADR-0017): same shape-preserving-write gate as `alias_sync_ctx`
    // above (no aliases required here - a write-family expression against
    // any YAML document can lose style/comments, not just an aliased one),
    // and only when the caller can use the result at all (`need_comments`).
    // `no_comments` below reconciles this against each result document once
    // evaluation finishes.
    //
    // #6880: a subtree of the pristine tree that says nothing (no comment, quoting, flow style,
    // anchor, tag or spelling on any node of it) is one node per node of the subtree for no
    // information: 85 MiB at 20 MiB of `users`, and `reconcile_presentation` builds a second
    // tree of the same size from it. The walk holds the one-word empty tree for each such
    // subtree as it finishes it, which every read answers the same, and
    // `reconcile_presentation` turns into an empty result without a walk. Not when something
    // reads or writes the tree by position or by shape: an alias mark is matched against it, a
    // metadata write (`style =`, `head_comment =`, `tag =`, ...) places something into it, and a
    // plain assignment from a read copies a source subtree's presentation.
    // The gate is read only when the snapshot is taken: a read, or a run with no use for
    // comments, does not walk the expression for it.
    let prune_silent_subtrees = || {
        !has_aliases
            && count_meta_assigns(expr) == 0
            && !writes_tag(expr)
            && !assign_reads_tree_by_shape(expr)
    };
    // #9005: a `load`ed file brings its own `<<` keys, whatever the input holds, and
    // `-o=json` needs its merge records to expand a nested one.
    let keep_merge_tree = !succinctly::yaml::merge_anchor_to_spec()
        && (succinctly::yaml::may_hold_merge_keys(cursor) || prints_loaded_document(expr));
    let presentation_sync_ctx = match ((need_comments || writes_tag(expr) || keep_merge_tree)
        && is_alias_sensitive_assign(expr))
    .then(|| match pristine_override {
        Some(sub) => Ok(sub),
        None if prune_silent_subtrees() => {
            to_owned_with_comments_pruned::<_, YqSemantics>(&cursor.value(), Some(&cursor))
        }
        None => to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)),
    }) {
        Some(snapshot) => {
            let Some(snapshot) = sink.materialize(DiagStyle::Yq, snapshot, &no_location()) else {
                return Ok(Vec::new());
            };
            Some(snapshot)
        }
        None => None,
    };

    // ADR-0030 P2 (#5429): a read printed as YAML keeps, on each array element the evaluator
    // copied from a node, that node's presentation, resolved from the handle the element carries.
    // A write reconciles its own presentation by position and is not given handles; nor is a run
    // whose output is no YAML unless it encodes a YAML string (`to_yaml`, `@yaml`, `tostring`,
    // #6933). JSON-sourced input carries no YAML flow style to preserve.
    let json_sourced = cursor.index().is_json_sourced();
    let encodes_yaml =
        !need_comments && !json_sourced && jq::presentation_src::expr_encodes_yaml(expr);
    let _presentation_gate = ((need_comments || encodes_yaml) && presentation_sync_ctx.is_none())
        .then(|| jq::presentation_src::enter(DocumentCursor::document_token(&cursor)));
    // Whether a result's tree is reconciled against the document's (a write, #739, or the replay of
    // an entries operator below), and so can hold a comment a write moved off its line (#7230).
    let mut reconciles = presentation_sync_ctx.is_some();
    // What the trees a replay below read said, where it gave the result a tree with an `*alias`
    // mark (#8273).
    let mut replay_origin: Option<ReplayOrigin> = None;
    // Whether a replay below produced a tree carrying an `*alias` mark or a `<<: *anchor` merge
    // record that needs anchor/merge soundness validation when the outer input has no aliases
    // (#8273, #8281).
    let mut replay_needs_soundness = false;

    // Resolve every `PATH <slot> = value` / `PATH <slot> |= filter` (#798)
    // in `expr` before evaluation begins, starting from the pristine
    // document and re-evaluating each earlier pipe stage to reach the
    // document each write actually sees -- comment/style/anchor never
    // depend on which result document is being produced (unlike a real
    // `set_path` write), so there's exactly one answer to compute
    // regardless of how many results `expr` yields, and computing it now
    // lets a validation failure (`unknown style bogus`) suppress the whole
    // result the same way `sink.materialize`'s other early returns in this
    // function already do, matching real yq's own "error, no document
    // printed" contract for this case.
    let resolved_meta_writes = match presentation_sync_ctx.as_ref() {
        Some((pristine, pristine_tree))
            if need_comments || writes_tag(expr) || writes_explode(expr) =>
        {
            match resolve_meta_assign_writes(
                expr,
                pristine,
                || {
                    has_aliases
                        || cursor.index().has_explicit_tags()
                        || succinctly::yaml::may_hold_merge_keys(cursor)
                },
                Some(pristine_tree),
                sink,
            ) {
                Some(writes) => writes,
                None => return Ok(Vec::new()),
            }
        }
        Some(_) => Vec::new(),
        // A route that keeps no comments of its own (several results, a constructed value, a
        // bind) cannot place a head, foot or `comments` write, and before #2796 raised for them
        // from the evaluator: say so instead of printing without it. A route with no use for
        // comments at all (`-o json`) has nothing to lose.
        None if need_comments && writes_head_foot_or_comments(expr) => {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "head_comment/foot_comment/comments = ... is only supported as a top-level \
                     pipe stage of a plain write (#2796)",
                ),
                &no_location(),
            );
            return Ok(Vec::new());
        }
        // The same refusal for a write behind a navigation (#2679) that
        // `evaluate_yaml_cursor` did not take (a path to one existing node whose write reads no
        // context of its own): `.[] | .b line_comment = "x"` places the comment on a node of a
        // *navigated* subtree, which this route has no tree for, and it was dropped without a
        // word -- the outcome #798's own triage ruled out. Only that shape: a write that a
        // later stage replaces (`.a style = "double" | .a + 1`) has nothing to lose.
        None if need_comments
            && !allow_nav_meta_fallthrough
            && meta_write_behind_navigation(expr) =>
        {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "metadata assignment (line_comment/style/anchor = ...) is not supported \
                     behind a navigation that is not a path to one existing node (`.a.b`, \
                     `.[0]`), one that reads the node's own context (`key`, `path`, `line`, a \
                     comment), a document with an alias in it, or a stage that calls a \
                     `def` (#2679)",
                ),
                &no_location(),
            );
            return Ok(Vec::new());
        }
        // `tag =` has a value effect even under `-o json`, so a route that places no metadata
        // write (a comma, a construction, a bind) refuses it too (#2796).
        None if writes_tag(expr) => {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "tag = ... is only supported as a top-level pipe stage of a plain write \
                     (#2796)",
                ),
                &no_location(),
            );
            return Ok(Vec::new());
        }
        None => Vec::new(),
    };

    let int_mapping_keys = jq::walk::contains_builtin(expr, |b| {
        matches!(b, Builtin::Del(_) | Builtin::DelPaths(_))
    })
    .then(|| jq::collect_int_mapping_keys(cursor));
    let int_keys_slice = int_mapping_keys.as_deref().unwrap_or(&[]);
    let alias_groups = alias_sync_ctx.map_or(&[][..], |(_, groups, _, _)| groups.as_slice());

    // #9166: a fold that copies document nodes is read by the passes as the one write that copies
    // them all. Not beside a `<<`, through which a path reaches another mapping's node.
    let fold_write = presentation_sync_ctx
        .as_ref()
        .filter(|_| need_comments && !succinctly::yaml::may_hold_merge_keys(cursor))
        .and_then(|(pristine_value, tree)| fold_copies::as_one_write(expr, pristine_value, tree));
    let written = fold_write.as_ref().unwrap_or(expr);

    // A value operand that is computed but still names one node (`.b // 0`, `select(true)`) or
    // runs under `as` bindings (#5249, #8516, #8742) is resolved into static reads for staged
    // reconciliation and the three presentation passes below. Resolved before `alias_identity` is
    // entered so probes run without mutating alias-sync state; skipped when `!need_comments`
    // (e.g. `-o=json`) because no presentation is emitted.
    let resolved_del = presentation_sync_ctx
        .as_ref()
        .filter(|_| need_comments)
        .and_then(|(pristine_value, _)| {
            resolve_data_dels(written, cursor, pristine_value, has_aliases)
        });
    let analysed = resolved_del.as_ref().unwrap_or(written);
    let resolved_chain = if need_comments {
        presentation_sync_ctx
            .as_ref()
            .and_then(|(pristine_value, pristine)| {
                resolve_computed_assign_value(
                    analysed,
                    pristine_value,
                    pristine,
                    alias_groups,
                    int_keys_slice,
                    succinctly::yaml::may_hold_merge_keys(cursor),
                )
            })
    } else {
        None
    };
    let pass_expr = resolved_chain.as_ref().map_or(analysed, |r| &r.expr);
    let drop_expr = resolved_chain
        .as_ref()
        .map_or(analysed, ResolvedAssignChain::drop_expr);
    let pristine_var_copies = resolved_chain
        .as_ref()
        .map_or(&[][..], |r| r.pristine_copies.as_slice());

    // #1351: for the duration of the write, let the evaluator's write entry
    // points see which positions share a node, so a path descending *through*
    // an alias (`.b.p = 9` on `b: *x`) lands on the anchor's node and every
    // alias slot follows -- see `jq::alias_identity`. Same gate as the sync
    // context above: nothing is installed for a read or an alias-free document.
    let mut alias_identity_guard =
        alias_ctx
            .as_ref()
            .map(|(pristine, groups, merged, merged_mappings)| {
                alias_identity::enter(
                    alias_identity::AliasTable::from_groups(groups.clone())
                        .with_merged(merged.clone())
                        .with_merged_mappings(merged_mappings.clone())
                        .with_pristine(pristine.clone()),
                )
            });
    // Which paths this write actually touches (#870), resolved from the
    // AST alone. Computed only when there is a pristine tree to reconcile
    // against at all, so a plain read pays nothing; `None` (a non-static
    // path) reconciles exactly as it did before #870.
    // #8234: a write whose right side yq never reads leaves the document as `PATH = null` does, so
    // where its own targets cannot be told (a right side that is no literal, past a `[]`), the
    // nodes it creates are those of that write (`.r["0"][] = error("m")` creates the string key
    // `"0"`). Asked under the alias table above, as the evaluator asks it.
    let write_targets = presentation_sync_ctx
        .as_ref()
        .and_then(|(pristine, _)| {
            collect_write_targets_with_aliases_and_int_keys(
                analysed,
                Some(pristine),
                alias_groups,
                int_keys_slice,
            )
            .or_else(|| {
                let placeholder = jq::yq_unread_rhs_write(expr, pristine)?;
                collect_write_targets_with_aliases_and_int_keys(
                    &placeholder,
                    Some(pristine),
                    alias_groups,
                    int_keys_slice,
                )
            })
        })
        .unwrap_or_default();
    // #4856: a query that is itself a `,` is answered branch by branch (see
    // `top_level_comma_branches`), so a node among computed values keeps its presentation.
    let comma_branches = top_level_comma_branches(expr);
    // A value with no live cursor of its own (an assignment/`del()`
    // result, a computed value, ...) has no comment/style to read directly
    // - but if it came from a shape-preserving write, `presentation_sync_ctx`
    // lets it recover whatever the write didn't touch instead of falling
    // back to genuinely empty (#739).
    // #7231: a chain that writes one node twice is reconciled a stage at a time, the presentation a
    // copy brings included (`staged` then keeps the whole-query copy pass below from running).
    // Not for a document with aliases, whose writes the evaluator redirects through them.
    let chained_stages = presentation_sync_ctx
        .as_ref()
        .filter(|_| !has_aliases)
        .and_then(|_| chained_write_stages(pass_expr, &write_targets));
    // #5431: stage-by-stage reconcile when a pipe modifies or deletes inside an array and then
    // rewrites that array whole (prepend, append, reverse, sort, ...).
    let array_rewrite_stages = presentation_sync_ctx
        .as_ref()
        .filter(|_| !has_aliases)
        .and_then(|(pristine, _)| array_rewrite_pipe(pass_expr, pristine));
    let staged = std::cell::Cell::new(false);
    // #8137: a value the filter constructs outright (`{"1": 5}`) has string keys, which a key
    // spelled like another type shows by being quoted. Only worked out when some key needs it.
    let constructed_keys = presentation_sync_ctx
        .is_none()
        .then(|| KeyShape::of(expr))
        .filter(KeyShape::needs_marks);
    // #8137: only a filter that is one write, with nothing but `del`s beside it (#9193), so that no
    // other stage replaces a node or writes a key the write spelled.
    let lone_write = is_one_write_among_dels(expr);
    let self_del_batches: std::cell::RefCell<Vec<Vec<jq::RemovalOp>>> =
        std::cell::RefCell::new(Vec::new());
    let has_unconditional_self_del = has_unconditional_self_deleting_update(expr);
    let no_comments = |v: OwnedValue| {
        let mut comments =
            presentation_sync_ctx
                .as_ref()
                .map_or_else(CommentTree::empty, |(pristine, tree)| {
                    let by_stage = array_rewrite_stages
                        .as_deref()
                        .and_then(|stages| {
                            reconcile_array_rewrites_by_stage(
                                pristine,
                                tree,
                                &v,
                                stages,
                                int_keys_slice,
                            )
                        })
                        .or_else(|| {
                            chained_stages.as_deref().and_then(|stages| {
                                reconcile_presentation_by_stage(
                                    pristine,
                                    tree,
                                    &v,
                                    stages,
                                    int_keys_slice,
                                )
                            })
                        });
                    staged.set(staged.get() || by_stage.is_some());
                    by_stage.unwrap_or_else(|| {
                        let batches = self_del_batches.borrow();
                        if !batches.is_empty()
                            && (write_targets.is_empty() || !has_unconditional_self_del)
                        {
                            if let Some((adj_val, adj_tree)) =
                                apply_self_delete_batches(pristine, tree, &batches)
                            {
                                return reconcile_presentation(
                                    &adj_val,
                                    &adj_tree,
                                    &v,
                                    &write_targets,
                                );
                            }
                        }
                        reconcile_presentation(pristine, tree, &v, &write_targets)
                    })
                });
        if let Some((pristine, _)) = presentation_sync_ctx.as_ref().filter(|_| lone_write) {
            // The writes alone: a `del` spells no key, and there can be one for every member.
            // Beside one, only a write that replaces a node: its keys are all its own, where a
            // path's may name a node the `del` has moved (`del(.a[0]) | .a[]["1"] = 5`).
            let beside_del = write_targets.iter().any(|t| t.kind == WriteKind::Del);
            let sets: Vec<WriteTarget> = write_targets
                .iter()
                .filter(|t| {
                    t.kind == WriteKind::Set
                        && (!beside_del
                            || t.literal_keys.as_ref().is_some_and(|keys| keys.replaces()))
                })
                .cloned()
                .collect();
            mark_string_keys(pristine, &v, &mut comments, &sets, || {
                has_aliases || succinctly::yaml::may_hold_merge_keys(cursor)
            });
        }
        if let Some((_, tree)) = presentation_sync_ctx.as_ref() {
            mark_recreated_string_keys(expr, tree, &v, &mut comments, &write_targets);
        }
        let comments = match presentation_sync_ctx.as_ref() {
            Some((pristine, tree)) => {
                let comments =
                    with_later_scalar_root_comments(&cursor, pristine, tree, &v, comments);
                let comments = without_scalar_root_head_after_bom(&cursor, &v, comments);
                if write_targets.is_empty() {
                    comments
                } else {
                    with_deleted_trailing_empty_foot(pristine, tree, &v, comments)
                }
            }
            None => comments,
        };
        (v, comments)
    };
    // `to_owned_with_comments` builds a full parallel `IndexMap`/`Vec` tree
    // alongside the `OwnedValue` one, just to carry comment text - wasted
    // work when the caller can't use it (`-o json`'s output never reads
    // `CommentTree` at all; see `output_value`'s JSON branch) (#710).
    //
    // #1982: the `need_comments == false` arm must still resolve through
    // the *cursor* (`generic_to_owned_cursor`, #747's tag-aware
    // materializer), not `generic_to_owned::<YqSemantics, _>(&c.value())` -- the latter
    // takes a bare value with no cursor attached, so an explicit tag
    // (`!!str 5`, `!!int "5"`, ...) has nowhere to be read from and
    // silently stops applying the moment `-o json` sets `need_comments`
    // to `false`. Confirmed live against yq v4.53.3: `!!str 5` must stay
    // the string `"5"` under `-P -o json` exactly as it does under `-P`'s
    // YAML output, which already went through the cursor-aware path.
    let owned_with_comments = |c: &YamlCursor<'_, W>| {
        if check_json_ints {
            if let Some(err) = succinctly::jq::yq_cursor_json_int_error(&c.value(), Some(c)) {
                return Err(err);
            }
        }
        if need_comments || keep_merge_tree {
            // The document-root/first-document/scalar-vs-collection gating
            // for a bare result's standalone head/foot now lives in
            // `to_owned_with_comments` itself (#2795 PR B review), since
            // the write path's pristine snapshot (`presentation_sync_ctx`
            // above) needs the exact same rule and was missing it.
            to_owned_with_comments::<_, YqSemantics>(&c.value(), Some(c)).map(|(v, comments)| {
                let comments = without_scalar_root_head_after_bom(c, &v, comments);
                (v, comments)
            })
        } else {
            generic_to_owned_cursor::<YqSemantics, _>(c).map(no_comments)
        }
    };

    // ADR-0030 P2 (#5429): a built value with the presentation its arrays' handles resolve to, under
    // the gate opened above; any other value as `no_comments` gives it.
    let with_source_presentation = |v: OwnedValue| match _presentation_gate
        .as_ref()
        .and_then(|_| source_presentation::tree_of(&v, &cursor))
    {
        Some(tree) => (v, tree),
        None => no_comments(v),
    };

    // Convert GenericResult to Vec<ResultWithComments>
    //
    // `One`/`Many` (as opposed to `OneCursor`/`ManyCursor`) only ever arise
    // from `eval_generic.rs`'s cursor-loss cascade, which requires an
    // already-cursor-less value to begin with (e.g. via the cursor-less
    // `eval()` entry point `jq`'s DOM path uses) — this function always
    // starts `eval_with_cursor_using` from a real `cursor`, so these two
    // arms are defensive/unreachable here today, kept for exhaustiveness
    // over the shared `GenericResult` enum.
    let convert = |sink: &mut ErrorSink,
                   result: GenericResult<_>|
     -> Result<Vec<ResultWithComments>> {
        match result {
            GenericResult::One(v) => {
                let Some(v) = sink.materialize(
                    DiagStyle::Yq,
                    generic_to_owned::<YqSemantics, _>(&v),
                    &no_location(),
                ) else {
                    return Ok(Vec::new());
                };
                Ok(vec![no_comments(v)])
            }
            GenericResult::OneCursor(c) => {
                let Some(v) =
                    sink.materialize(DiagStyle::Yq, owned_with_comments(&c), &no_location())
                else {
                    return Ok(Vec::new());
                };
                Ok(vec![v])
            }
            GenericResult::Many(vs) => {
                let Some(vs) = sink.materialize(
                    DiagStyle::Yq,
                    vs.iter()
                        .map(generic_to_owned::<YqSemantics, _>)
                        .collect::<core::result::Result<Vec<_>, _>>(),
                    &no_location(),
                ) else {
                    return Ok(Vec::new());
                };
                Ok(vs.into_iter().map(&no_comments).collect())
            }
            GenericResult::ManyCursor(cs) => {
                let Some(vs) = sink.materialize(
                    DiagStyle::Yq,
                    cs.iter()
                        .map(owned_with_comments)
                        .collect::<core::result::Result<Vec<_>, _>>(),
                    &no_location(),
                ) else {
                    return Ok(Vec::new());
                };
                Ok(vs)
            }
            // This is the DOM/slow path (`evaluate_yaml_direct_filtered`'s
            // fallback), reached only when `can_use_m2_streaming` rejects the
            // expression or a flag (`--sort-keys`, color, `--tab`, `--slurp`,
            // `--null-input`, named vars, ...) forces DOM output for every query
            // shape, not just `keys_unsorted`. `syq 'keys_unsorted'` under
            // default flags takes the M2 fast path instead, which streams each
            // key from `fields` without materializing (#685); this arm stays a
            // plain materializing fallback since the DOM path materializes
            // everything else here too. Sort iff `sorted` (#683) -- though in
            // practice `sorted` is always `false` here: `run_yq` always parses
            // in `ParserMode::Yq`, where the `keys` keyword itself resolves to
            // `Builtin::KeysUnsorted` (matching real yq's document-order
            // semantics, see `parser.rs`'s `keys`/`keys_unsorted` handling), so
            // `Builtin::Keys` can never reach this arm through the `yq` CLI.
            // Handled anyway for exhaustiveness and because the generic
            // evaluator is shared with `jq` (#140's `Pipe` dispatch is generic
            // over `V: DocumentValue`).
            GenericResult::LazyKeys {
                fields,
                sorted,
                collapse,
            } => {
                let Some(mut keys) = sink.materialize(
                    DiagStyle::Yq,
                    effective_keys(&fields, collapse),
                    &no_location(),
                ) else {
                    return Ok(Vec::new());
                };
                if sorted {
                    keys.sort();
                }
                let value = OwnedValue::Array(keys.into_iter().map(OwnedValue::string).collect());
                // #5469: each key is its node, so it keeps that node's anchor, tag, quoting or
                // alias, as the streaming route writes it. A sorted result is in another order.
                let tree = (need_comments && !sorted)
                    .then(|| reshape_presentation::key_nodes(&fields, collapse))
                    .flatten();
                Ok(vec![match tree {
                    Some(tree) => (value, tree),
                    None => no_comments(value),
                }])
            }
            // Same reasoning as `LazyKeys` above, for array `keys`/
            // `keys_unsorted` (#684).
            GenericResult::LazyIndexRange(len) => Ok(vec![no_comments(OwnedValue::Array(
                (0..len).map(|i| OwnedValue::Int(i as i64)).collect(),
            ))]),
            // Same reasoning as `LazyKeys`/`LazyIndexRange` above, for a
            // composed `map` chain (#724, #725) that never resolved into a
            // narrower shape before reaching this materializing DOM boundary.
            //
            // A sequence whose elements are still document nodes keeps what each node
            // carries (its tag, comment, anchor and quoting), as `map(.)` does (#5429). A
            // mapping's key node is one of them: yq prints it quoted as written (#5445).
            GenericResult::LazySeq(seq) => {
                let keeps_nodes = need_comments && presentation_sync_ctx.is_none();
                let built = if keeps_nodes {
                    let (flow, tagged) = (seq.is_yq_flow_map(), seq.is_yq_tagged_map());
                    // ADR-0030 P2 (#5429): an element the evaluator built (`map({"k": .a})`) keeps
                    // the presentation its handles resolve to.
                    seq.drain_atomic().map(|items| {
                        reshape_presentation::sequence_of_nodes_with(items, |v| {
                            _presentation_gate
                                .as_ref()
                                .and_then(|_| source_presentation::tree_of(v, &cursor))
                        })
                        .map(|(val, mut tree)| {
                            apply_yq_map_meta(&mut tree, flow, tagged);
                            (val, tree)
                        })
                    })
                } else {
                    seq.materialize_atomic::<YqSemantics>()
                        .map(|v| Ok(no_comments(v)))
                };
                match built {
                    Ok(Ok(pair)) => Ok(vec![pair]),
                    Ok(Err(e)) | Err(jq::Control::Error(e)) => {
                        sink.report(DiagStyle::Yq, &e, &no_location());
                        Ok(vec![])
                    }
                    Err(jq::Control::Break(label)) => {
                        sink.report_break(DiagStyle::Yq, &label, &no_location());
                        Ok(vec![])
                    }
                    Err(jq::Control::Halt(code)) => {
                        sink.request_halt(code);
                        Ok(vec![])
                    }
                }
            }
            // jq mode builds this; yq never does, but the DOM boundary answers it
            // as the owned object it stands for (#4044).
            GenericResult::LazyObject(obj) => {
                let object = sink.materialize(
                    DiagStyle::Yq,
                    obj.materialize_atomic::<YqSemantics>(),
                    &no_location(),
                );
                Ok(object.map(no_comments).into_iter().collect()) // patchcov: coverage tolerate-line reason="unreachable: only jq mode builds a LazyObject; this arm is the exhaustiveness answer for the shared enum (#4044)"
            }
            GenericResult::None => Ok(vec![]),
            // Real yq streams nothing before a top-level error/break — a
            // `Partial`'s already-produced prefix is discarded the same way an
            // outright `Error`/`Break` already is (#2392). `Halt` is the one
            // control that keeps its prefix (jq's own `halt` contract, #791/
            // #1897), so it stays its own arm below.
            // An `-o=<format>` encoder runs while yq prints, so the results before the one it
            // refuses are printed (#6923).
            GenericResult::Partial(vs, jq::Control::Error(e)) if e.is_output_encoder() => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                Ok(vs.into_iter().map(no_comments).collect())
            }
            GenericResult::Error(e) | GenericResult::Partial(_, jq::Control::Error(e)) => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                Ok(vec![])
            }
            GenericResult::Owned(v) => Ok(vec![with_source_presentation(v)]),
            GenericResult::ManyOwned(vs) => {
                Ok(vs.into_iter().map(with_source_presentation).collect())
            }
            GenericResult::Break(label) | GenericResult::Partial(_, jq::Control::Break(label)) => {
                sink.report_break(DiagStyle::Yq, &label, &no_location());
                Ok(vec![])
            }
            // `halt`/`halt_error` (#791): not a diagnostic, so no `sink.report*`
            // call — `request_halt` records the exit code for the caller's loop
            // to short-circuit on, without touching `hit`/`report_count`.
            GenericResult::Halt(code) => {
                sink.request_halt(code);
                Ok(vec![])
            }
            // The outputs already produced no longer vanish behind the failure
            // (#400, #494) — but only for `Halt`; see the merged `Error`/`Break`
            // arms above (#2392).
            GenericResult::Partial(vs, jq::Control::Halt(code)) => {
                sink.request_halt(code);
                Ok(vs.into_iter().map(no_comments).collect())
            }
        }
    };
    let alias_rebased;
    let rebased_groups;
    let cleared_merges;
    let trimmed_merges;
    // #9000, #9001: a write that replaced a container above an anchor or a merge source took the
    // sharing apart.
    let detached;
    // #2427: a comma whose results' origins are read keeps its branches apart only when each
    // branch's origin is known from its text (`.name, "x"`); any other is evaluated whole on the
    // route that reads each result's origin, as the M2 route does. Internal `CoreRoute::inner`
    // probes and write-prefix passes never record per-result origins (#9474).
    let read_origins =
        (places_held_comments || keeps_scalar_tree) && dom_reads_origins(cursor.document_index());
    let tok = DocumentCursor::document_token(&cursor);
    let mut local_nodes = ((places_held_comments || keeps_scalar_tree)
        && SPLIT_NODES.with(|s| s.borrow().as_ref().is_some_and(|(t, _, _)| *t == tok)))
    .then(Vec::new);
    fn cursor_ids<V: DocumentValue>(r: &GenericResult<V>) -> Option<Vec<Option<usize>>> {
        match r {
            GenericResult::OneCursor(c) => Some(vec![Some(c.node_id())]),
            GenericResult::ManyCursor(cs) => Some(cs.iter().map(|c| Some(c.node_id())).collect()),
            _ => None,
        }
    }
    let mut conv = |sink: &mut ErrorSink, r: GenericResult<_>| {
        let ids = local_nodes.as_ref().and_then(|_| cursor_ids(&r));
        let pairs = convert(sink, r)?;
        if let Some(n) = local_nodes.as_mut() {
            match ids {
                Some(ids) if ids.len() == pairs.len() => n.extend(ids),
                _ => n.extend(std::iter::repeat_n(None, pairs.len())),
            }
        }
        Ok::<_, anyhow::Error>(pairs)
    };
    let branch_origins = read_origins.then(|| {
        comma_branches
            .as_ref()
            .and_then(|branches| dom_branch_origins(branches, cursor.document_index()))
    });
    let comma_branches = comma_branches.filter(|_| !matches!(branch_origins, Some(None)));
    let branch_origins = branch_origins.flatten();
    let use_yaml_fmt = _presentation_gate.is_some() && !json_sourced;
    let yaml_from_sources = |v: &OwnedValue, yaml: Option<(usize, bool)>| {
        if !matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_)) {
            return None;
        }
        let tree = source_presentation::tree_of(v, &cursor)?;
        Some(match yaml {
            Some((indent, trailing_newline)) => {
                format_yaml_value_from_tree(v, &tree, indent, trailing_newline)
            }
            // `@props` / `to_props`.
            None => jq::format_yq_props_from_tree(v, &tree),
        })
    };
    let mut docs = match comma_branches {
        None => {
            let self_del_guard = presentation_sync_ctx
                .is_some()
                .then(jq::yq_self_delete_log::enter);
            // #2427: each result with its document and file, as yq's printer reads them.
            let with_origins = read_origins.then(|| {
                run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || {
                    generic_results_with_origins(expr, cursor)
                })
            });
            let result = match with_origins {
                Some(_) => GenericResult::None,
                None => run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || {
                    eval_with_cursor_using::<YqSemantics, _>(expr, cursor)
                }),
            };
            alias_rebased = alias_identity::was_rebased();
            rebased_groups = alias_identity::rebased_groups();
            cleared_merges = alias_identity::cleared_merges();
            trimmed_merges = alias_identity::trimmed_merge_lists();
            detached = alias_identity::detached_tables();
            *self_del_batches.borrow_mut() = jq::yq_self_delete_log::take();
            drop(self_del_guard);
            drop(alias_identity_guard.take());
            match with_origins {
                Some((results, origins)) => {
                    // As one result: a failure anywhere prints nothing (#2392).
                    let reports = sink.report_count();
                    // Sized as the results: every document's results are kept until the run
                    // prints them.
                    let mut converted = Vec::with_capacity(results.len());
                    let mut converted_origins = Vec::with_capacity(results.len());
                    let mut origins = origins.into_iter();
                    for result in results {
                        let origin = origins.next();
                        let pairs = run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || {
                            conv(sink, result)
                        })?;
                        if let Some(origin) = origin {
                            converted_origins.extend(std::iter::repeat_n(origin, pairs.len()));
                        }
                        converted.extend(pairs);
                        if sink.halted().is_some() {
                            break;
                        }
                    }
                    if sink.report_count() != reports {
                        converted.clear();
                        converted_origins.clear();
                    }
                    set_last_dom_origins(converted_origins);
                    Ok(converted)
                }
                None => run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || conv(sink, result)),
            }
        }
        Some(branches) => {
            // Each branch is evaluated and converted on its own: a node keeps the comments, style
            // and anchors its cursor carries, a computed value has none (#4856). An error anywhere
            // prints nothing, as for the whole query (#2392), and a `halt` keeps what came before.
            let self_del_guard = presentation_sync_ctx
                .is_some()
                .then(jq::yq_self_delete_log::enter);
            let mut all: Vec<ResultWithComments> = Vec::new();
            let mut all_origins: Vec<jq::ResultOrigin> = Vec::new();
            let mut failed = false;
            for (at, branch) in branches.into_iter().enumerate() {
                let _ = jq::yq_self_delete_log::take();
                let reports = sink.report_count();
                let branch_result = run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || {
                    eval_with_cursor_using::<YqSemantics, _>(branch, cursor)
                });
                *self_del_batches.borrow_mut() = jq::yq_self_delete_log::take();
                let converted = run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || {
                    conv(sink, branch_result)
                })?;
                if sink.report_count() != reports {
                    failed = true;
                    break;
                }
                if let Some(origins) = &branch_origins {
                    all_origins.extend(std::iter::repeat_n(origins[at], converted.len()));
                }
                all.extend(converted);
                if sink.halted().is_some() {
                    break;
                }
            }
            alias_rebased = alias_identity::was_rebased();
            rebased_groups = alias_identity::rebased_groups();
            cleared_merges = alias_identity::cleared_merges();
            trimmed_merges = alias_identity::trimmed_merge_lists();
            detached = alias_identity::detached_tables();
            drop(self_del_guard);
            drop(alias_identity_guard.take());
            if branch_origins.is_some() {
                set_last_dom_origins(if failed { Vec::new() } else { all_origins });
            }
            Ok(if failed { Vec::new() } else { all })
        }
    };
    if let Some(n) = local_nodes.filter(|n| docs.as_ref().is_ok_and(|r| n.len() == r.len())) {
        SPLIT_NODES.with(|s| {
            if let Some((_, _, slot)) = s.borrow_mut().as_mut() {
                *slot = n;
            }
        });
    }

    // #3615: only containers need source style: bare scalar results strip
    // it below. Trace after evaluation so errors and scalar computations
    // pay no presentation snapshot cost. The source cursor is immutable.
    // The allowlist excludes effects and context-sensitive expressions.
    // The generic evaluator owns semantics, including typed/duplicate keys;
    // a mismatching trace must not supply a guessed tree.
    let mut document_tree: Option<CommentTree> = None;
    if (need_comments || keep_merge_tree) && reshape_presentation::navigation_construction(expr) {
        // #865: a construction of plain reads is replayed from the nodes it names.
        if let Ok(results) = &mut docs {
            if results.len() == 1
                && (keeps_scalar_tree
                    || matches!(results[0].0, OwnedValue::Array(_) | OwnedValue::Object(_)))
            {
                if let Some((traced, tree)) =
                    reshape_presentation::trace_navigation_construction(expr, &cursor)
                {
                    if results[0].0 == traced
                        || reshape_presentation::matches_listed_keys(&results[0].0, &traced, &tree)
                    {
                        results[0].1 = tree;
                        if holds_write(expr) {
                            reconciles = true;
                        }
                    }
                }
            }
        }
    } else if ((need_comments && reshape_presentation::needed(expr))
        || (!need_comments && keep_merge_tree && reshape_presentation::needed_for_merge_tree(expr)))
        && (cursor.text().len() <= PICK_REPLAY_MAX_BYTES
            || !reshape_presentation::contains_pick(expr))
    {
        if let Ok(results) = &mut docs {
            if results.len() == 1
                && (keeps_scalar_tree
                    || matches!(results[0].0, OwnedValue::Array(_) | OwnedValue::Object(_)))
            {
                let input =
                    to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)).ok();
                let _trace_alias_guard =
                    alias_ctx
                        .as_ref()
                        .map(|(pristine, groups, merged, merged_mappings)| {
                            alias_identity::enter(
                                alias_identity::AliasTable::from_groups(groups.clone())
                                    .with_merged(merged.clone())
                                    .with_merged_mappings(merged_mappings.clone())
                                    .with_pristine(pristine.clone()),
                            )
                        });
                let reshaped = input.as_ref().and_then(|input| {
                    reshape_presentation::trace_with_aliases(expr, input, alias_groups)
                });
                drop(_trace_alias_guard);
                if let Some((traced, tree)) = reshaped {
                    if results[0].0 == traced
                        || reshape_presentation::matches_listed_keys(&results[0].0, &traced, &tree)
                    {
                        // #8273, #8281: a replay can carry `*alias` marks or `<<: *anchor` merge
                        // records from a `load`ed document even when the outer input has no
                        // aliases; run anchor/merge soundness whenever the replayed tree holds
                        // either. `ReplayOrigin` is still consulted for key aliases when no
                        // arithmetic/merge operator ran and no anchor name is redeclared.
                        if need_comments && !has_aliases {
                            let has_alias = holds_alias_mark(&tree);
                            if has_alias && !computes(expr) {
                                let mut sources: Vec<ResultWithComments> = loaded_files(expr)
                                    .iter()
                                    .filter_map(|name| load_document_pair(name))
                                    .collect();
                                sources.extend(input.iter().cloned());
                                replay_origin = ReplayOrigin::new(&sources, &tree);
                            }
                            if has_alias || holds_merge_record(&tree) {
                                replay_needs_soundness = true;
                            }
                        }
                        results[0].1 = tree;
                        reconciles = true;
                    }
                }
                // #7081: the document's own tree, for what yq prints before it, is the one just read.
                document_tree = input.map(|(_, tree)| tree);
            }
        }
    }

    // #8137: after the replays above, which give a construction of reads its tree.
    if let (Some(shape), Ok(results)) = (&constructed_keys, &mut docs) {
        for (value, tree) in results.iter_mut() {
            shape.mark(value, tree, None, KeyWrite::Replace);
        }
    }

    // #7081: what yq prints before the document (the comments above it and an explicit `---`, and the
    // root's head comment) comes with the result of an entries operator over the whole document,
    // whether or not the replay above could place the rest of its comments. Not after a byte-order
    // mark, where yq reads the comments above the first node as that node's (#6762, #7084): their
    // place in an entries result is the first entry's (#7089).
    // #7240: so does a `sort`, `reverse` or `unique` of the document's own sequence, which yq reorders
    // in place (the streaming route's `stream_reordered_sequence_head`).
    // #7099: so do `map`, `map_values` and `omit` over a scalar or null document, whose result is a
    // scalar or the `[]` a null becomes.
    let scalar_document_leading = (reshape_presentation::carries_scalar_document_leading(expr)
        || reshape_presentation::carries_scalar_root_roundtrip(expr))
        && !cursor.index().synthesized_empty()
        && !matches!(
            cursor.value(),
            YamlValue::Mapping(_) | YamlValue::Sequence(_)
        );
    if need_comments
        && !cursor.index().after_bom()
        && (reshape_presentation::carries_document_leading(expr)
            || matches!(split_reorder_read(expr), Some((None, _)))
            || scalar_document_leading)
    {
        if let Ok(results) = &mut docs {
            if results.len() == 1
                && (scalar_document_leading
                    || matches!(results[0].0, OwnedValue::Array(_) | OwnedValue::Object(_)))
            {
                let root = document_tree.take().or_else(|| {
                    to_owned_with_comments_pruned::<_, YqSemantics>(&cursor.value(), Some(&cursor))
                        .ok()
                        .map(|(_, tree)| tree)
                });
                if let Some(root) = root {
                    reshape_presentation::carry_document_leading(&mut results[0].1, &root);
                }
            }
        }
    }

    // #6986: a `map` over a flow-style node prints in flow, whatever its body, as in yq.
    if need_comments {
        if let Ok(results) = &mut docs {
            restyle_flow_map_result(expr, cursor, results);
        }
    }

    // When `alias_identity` rebased past a `del`/`delpaths` during evaluation (#8762), every write
    // has already been mirrored against the live rebased positions; running the pristine-coordinate
    // fallback here would read stale positions and risk overwriting an item that shifted into an
    // anchor's old index.
    if !alias_rebased {
        if let Some((pristine, groups, merged, _)) = alias_sync_ctx {
            if let Ok(docs) = &mut docs {
                for (value, _comments) in docs.iter_mut() {
                    let merged = detached.as_ref().map_or(merged, |d| &d.merged);
                    sync_merged_members(value, pristine, merged);
                    let groups = detached.as_ref().map_or(groups, |d| &d.groups);
                    sync_aliased_paths(value, pristine, groups);
                }
            }
        }
    }

    // Copy the source's trailing comment and flow style through a plain assignment from a static
    // read (#5249). It comes before the alias pass below and carries no anchor mark of its own,
    // so that pass stays the one place an alias mark is decided.
    let mut appended_all = true;
    if let Some((pristine_value, pristine)) = presentation_sync_ctx.as_ref() {
        for (value, comments) in docs.iter_mut().flatten() {
            if !staged.get() {
                propagate_assign_copied_presentation(
                    pass_expr,
                    value,
                    pristine_value,
                    pristine,
                    comments,
                );
            }
            // After a stage-by-stage reconcile too: it checks each slot against the value (#8793).
            appended_all &= propagate_appended_copy_presentation(
                pass_expr,
                value,
                pristine_value,
                pristine,
                comments,
            );
            if !pristine_var_copies.is_empty() {
                apply_pristine_var_copies(
                    pristine_var_copies,
                    value,
                    pristine_value,
                    pristine,
                    comments,
                );
            }
        }
    }

    // Propagate an alias mark through a plain assignment whose value is a
    // static read of an aliased node (#2497): see
    // `propagate_assign_alias_marks`'s own doc comment for the full
    // rationale. Gated on `presentation_sync_ctx` (exactly "there is a
    // reconciled `CommentTree` here worth revisiting") and `has_aliases`
    // (mirroring the gate below on `enforce_anchor_soundness`, the only
    // thing that can act on a mark this pass sets or clears): an
    // alias-free document has no `Aliases` mark anywhere to copy or drop,
    // so there is nothing for this pass to do. Must run after
    // `reconcile_presentation` has produced each result document's tree
    // (via `no_comments`/`owned_with_comments` above) and before
    // `enforce_anchor_soundness` below, which is what actually decides
    // whether the mark this pass adds is safe to keep.
    if has_aliases && presentation_sync_ctx.is_some() {
        if let Ok(docs) = &mut docs {
            let pristine_ctx = presentation_sync_ctx
                .as_ref()
                .map(|(value, tree)| (value, tree));
            for (value, comments) in docs.iter_mut() {
                if !self_del_batches.borrow().is_empty()
                    && !rebased_groups.is_empty()
                    && !staged.get()
                {
                    if let Some((_, pristine_tree)) = pristine_ctx {
                        restore_rebased_alias_marks(
                            pass_expr,
                            value,
                            pristine_tree,
                            comments,
                            &rebased_groups,
                        );
                    }
                }
                propagate_assign_alias_marks(
                    pass_expr,
                    value,
                    pristine_ctx,
                    alias_groups,
                    comments,
                );
                if !pristine_var_copies.is_empty() {
                    if let Some((pristine_value, pristine_tree)) = pristine_ctx {
                        apply_pristine_var_copy_aliases(
                            pristine_var_copies,
                            value,
                            pristine_value,
                            pristine_tree,
                            comments,
                        );
                    }
                }
            }
        }
    }

    // The same for a scalar's source spelling (#2875): not gated on `has_aliases`, since a
    // document with no alias in it still holds `a:` and `a: ~`.
    if let Some((pristine_value, pristine_tree)) = presentation_sync_ctx.as_ref() {
        let unfollowed = has_unfollowed_write(written);
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                if !staged.get() || unfollowed {
                    if !appended_all || unfollowed {
                        drop_replaced_tagged_text(
                            written,
                            drop_expr,
                            Some(pristine_value),
                            comments,
                        );
                    }
                    propagate_assign_spellings(
                        written,
                        pass_expr,
                        value,
                        pristine_value,
                        pristine_tree,
                        comments,
                    );
                }
                if !pristine_var_copies.is_empty() {
                    apply_pristine_var_copy_spellings(
                        pristine_var_copies,
                        value,
                        pristine_value,
                        pristine_tree,
                        comments,
                    );
                }
            }
        }
    }

    // #5469: overlay key-node presentation onto targets written by resolved `keys` writes
    // (`.c |= keys`, `. |= keys`, `.d = (.c | keys)`, ...), keeping each target's reconciled
    // container metadata (`&anchor`, `!tag`, head/foot/key comments) before metadata writes,
    // held-comment placement, `-P` style stripping, and anchor soundness run.
    if need_comments && !keys_write_overlays.is_empty() {
        if let Ok(docs) = &mut docs {
            let pristine_value = presentation_sync_ctx.as_ref().map(|(pv, _)| pv);
            for (value, comments) in docs.iter_mut() {
                apply_keys_write_overlays(&keys_write_overlays, value, pristine_value, comments);
            }
        }
    }

    // #9492: strings produced by yq's `tostring` of a non-string value carry `DoubleQuotedStyle`.
    // Placed before metadata writes, bare-scalar unwrapping, and `-P` style stripping so each
    // overrides or clears `"double"` as yq does.
    if jq::tostring_style::has_marks() {
        if let Ok(docs) = &mut docs {
            let pristine_value = presentation_sync_ctx.as_ref().map(|(pv, _)| pv);
            for (value, comments) in docs.iter_mut() {
                apply_tostring_styles(value, pristine_value, comments);
            }
        }
    }

    // Apply every `PATH <slot> = value` write resolved above (#798) into
    // each result document's own reconciled tree -- same "mutate the
    // already-reconciled tree in place" timing as `propagate_assign_alias_marks`
    // just above, and independent of `has_aliases`: a metadata write matters
    // whether or not the document has any `&anchor`/`*alias` in it at all.
    if !resolved_meta_writes.is_empty() {
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                if let Err(refusal) = apply_meta_assign_writes(
                    &resolved_meta_writes,
                    value,
                    comments,
                    keep_merge_tree,
                ) {
                    // A write the comment tree cannot place exactly (#2796): no document is
                    // printed, as for any other metadata write that fails.
                    sink.report(DiagStyle::Yq, &refusal, &no_location());
                    return Ok(Vec::new());
                }
            }
        } // patchcov: coverage tolerate-line reason="unreachable: every arm of the `match result { .. }` above that assigns `docs` (L3492-3622) constructs `Ok(..)` -- none ever produces `Err`, so this `if let`'s implicit else can't be taken; symmetric to L1625's `?` (#798)"
    }

    // A bare top-level/navigated scalar result drops all its own styling,
    // matching real `yq` (#852) - unlike a scalar nested inside a mapping/
    // sequence, which keeps it (`a: "x"` stays quoted when output as part
    // of the whole document; a standalone `.a` result doesn't). Both
    // `to_owned_with_comments` and `reconcile_presentation` above capture/
    // preserve style uniformly for every node including the root, so this
    // needs its own always-on, top-level-only pass, independent of
    // `need_comments`/`is_alias_sensitive_assign` — real `yq` does this
    // unconditionally, not just for shape-preserving writes.
    //
    // A bare scalar's own `&anchor` goes the same way (#763): real `yq`
    // prints `1`, not `&x 1`, for `.a` on `a: &x 1` — already pinned by
    // `test_yaml_bare_scalar_anchor_dropped_on_query_result_712`. Clearing
    // the whole `NodeMeta` here covers an alias mark too, which
    // `enforce_anchor_soundness` below would drop regardless (see
    // `output_value`'s own note on why a root `*name` is never emittable).
    //
    // The standalone *head* comment is the one exception (#2795 PR B): real
    // `yq` keeps it for the true, unnavigated document root (`. ` on
    // `# h\n42\n` prints `# h`), even though it drops style and anchor there
    // too. `owned_with_comments` above already cleared `comments`' head/foot
    // for every navigated-away scalar, so whatever survives to here is
    // exactly the root case -- `.with_head_foot` carries it through this
    // rebuild unchanged. The *foot* is dropped unconditionally instead,
    // root included (`# h\n42\n# f\n` prints `# h\n42`, live-verified) --
    // real yq's own asymmetry, not a succinctly gap.
    // #7093: not for `--unwrapScalar=false`, where the scalar is a node and keeps them.
    let unwrap_bare_scalars =
        !keeps_scalar_tree && !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
    if let Ok(docs) = &mut docs {
        for (value, comments) in docs.iter_mut() {
            if unwrap_bare_scalars {
                unwrap_bare_scalar_tree(value, comments, true);
            }
        }
    }

    // A line comment yq's encoder cannot write on its node's line waits for a later one (#4377,
    // #7230, #8999): the comment of a flow collection `-P` writes in block style, of a scalar a
    // write replaced with a block collection, and of a key whose value is a flow collection,
    // alias or commented scalar. Before the style is gone, which says which collections are
    // written in flow.
    if need_comments
        && places_held_comments
        && (strip_style
            || reconciles
            || cursor.index().has_line_comments()
            || !resolved_meta_writes.is_empty())
    {
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                defer_held_line_comments(value, comments, strip_style);
            }
        }
    }

    // #8721: drop merge records on mappings whose `<<` key was deleted (`del(.y["<<"])`,
    // `delpaths`, `(.y) |= del(.["<<"])`), even when all merged keys had local overrides.
    if !cleared_merges.is_empty() {
        if let Ok(docs) = &mut docs {
            for (_value, comments) in docs.iter_mut() {
                for path in &cleared_merges {
                    let steps: Option<Vec<TreeStep<'_>>> = path
                        .iter()
                        .map(|step| match step {
                            OwnedValue::String(k) => Some(TreeStep::Key(k.as_str())),
                            OwnedValue::Int(i) => usize::try_from(*i).ok().map(TreeStep::Index),
                            _ => None,
                        })
                        .collect();
                    if let Some(steps) = steps {
                        if let Some(node) = comment_tree_at_path_mut(comments, &steps) {
                            node.meta_mut().clear_merge_record();
                        }
                    }
                }
            }
        }
    }

    if let (false, Ok(docs)) = (trimmed_merges.is_empty(), &mut docs) {
        for (_, comments) in docs {
            for (path, indices) in &trimmed_merges {
                let steps: Option<Vec<_>> = path
                    .iter()
                    .map(|s| {
                        s.as_str()
                            .map(TreeStep::Key)
                            .or_else(|| usize::try_from(s.as_i64()?).ok().map(TreeStep::Index))
                    })
                    .collect();
                if let Some(mut meta) = steps
                    .as_deref()
                    .and_then(|s| comment_tree_at_path_mut(comments, s))
                    .map(CommentTree::meta_mut)
                {
                    if let Some(MergeSlotRecord::Merge(e)) = meta.merge_record_mut().and_then(|r| {
                        r.slots
                            .iter_mut()
                            .find(|s| matches!(s, MergeSlotRecord::Merge(e) if e.is_sequence))
                    }) {
                        if indices.is_empty() {
                            e.anchors.clear();
                        } else {
                            let n = e.anchors.len();
                            for &i in indices.iter().rev().filter(|&&i| i < n) {
                                e.anchors.remove(i);
                            }
                        }
                    }
                }
            }
        }
    }

    // `-P`/`--pretty-print` (#705) forces block/plain style regardless of
    // source — a real style-clearing step, not just "there's no style data
    // to clear" like before #739's style tracking existed. Comments and
    // anchor marks stay (`-P` only ever claimed to affect style, and real
    // `yq -P '.'` does keep `&x`/`*x`), so this only touches the style slot
    // of every node, not the tree shape.
    if strip_style {
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                *comments = strip_presentation_style(value, comments);
            }
        }
    }

    // Last, once every other pass has settled the values and the marks:
    // strip any `*alias` this document can no longer resolve (#763). Must
    // run after `sync_aliased_paths` above, whose whole job is making an
    // alias's value agree with its anchor's again — running before it would
    // see stale values and drop marks that are about to become valid.
    //
    // `has_aliases` gates it the way it gates `alias_sync_ctx` above, and
    // for a stronger reason than "probably nothing to do": this pass only
    // ever clears `Aliases` marks and never touches a `Declares` one, so a
    // document with no `*name` anywhere has nothing it *could* change. The
    // walk is not free — it visits every node of the reconciled tree — and
    // an alias-free document is the overwhelmingly common case.
    // An `alias = "x"` write (#5483) adds an `Aliases` mark to a document that had none, so it
    // needs the pass too.
    // #8502: only a document printed as YAML here has its dropped `<<` aliases resolved; a result
    // another encoder writes, or one navigated into first, is not.
    let printed = need_comments && places_held_comments;
    let settle =
        |value: &mut OwnedValue, comments: &mut CommentTree, origin: Option<&ReplayOrigin>| {
            if printed {
                enforce_anchor_soundness_printed(value, comments, sort_keys, origin);
            } else {
                enforce_anchor_soundness_from(value, comments, sort_keys, origin);
            }
        };
    // Anchor soundness is a YAML-emission rule (#763): non-YAML output (e.g. `-o=json`) emits no
    // `&anchor`/`*alias` syntax, and default-mode JSON merge expansion (#8740, #8262) needs `*alias`
    // marks preserved on navigated/omitted subtrees whose anchor lies outside the result.
    if need_comments {
        if let Ok(docs) = &mut docs {
            if has_aliases || writes_alias(expr) {
                for (value, comments) in docs.iter_mut() {
                    settle(value, comments, None);
                }
            } else if replay_needs_soundness {
                // #8273, #8281: validate `*alias` marks (consulting `replay_origin` for key
                // aliases when available, and falling back to full anchor soundness after
                // arithmetic/merge operators or redeclared anchors) and recorded `<<: *anchor`
                // merges on a replayed document even when the outer input has no aliases.
                let origin = replay_origin.as_ref();
                for (value, comments) in docs.iter_mut() {
                    settle(value, comments, origin);
                }
            }
        }
    }

    docs
}

/// Overlay key-node presentation trees produced by [`reshape_presentation::resolve_keys_writes`]
/// onto each matching target of `tree` (#5469), preserving the target's reconciled container
/// metadata (`&anchor`, `!tag`, head/foot/key comments) and dropping empty-flow style when a
/// non-empty block `keys` result grows an empty flow collection.
fn apply_keys_write_overlays(
    overlays: &[reshape_presentation::KeysWriteOverlay],
    value: &OwnedValue,
    pristine_value: Option<&OwnedValue>,
    tree: &mut CommentTree,
) {
    for overlay in overlays {
        if owned_value_at(value, &overlay.target) != Some(&overlay.value) {
            continue;
        }
        let steps: Vec<TreeStep<'_>> = overlay
            .target
            .iter()
            .map(|step| match step {
                MetaPathStep::Key(k) => TreeStep::Key(k.as_str()),
                MetaPathStep::Index(i) => TreeStep::Index(*i),
            })
            .collect();
        let Some(target) = comment_tree_at_path_or_create_mut(tree, &steps) else {
            continue;
        };
        let mut meta = target.meta().clone();
        if overlay.explicit_flow {
            meta.style = "flow";
        } else if meta.style == "flow"
            && ((matches!(
                pristine_value.and_then(|pv| owned_value_at(pv, &overlay.target)),
                Some(OwnedValue::Array(items)) if items.is_empty()
            ) && matches!(&overlay.value, OwnedValue::Array(items) if !items.is_empty()))
                || (matches!(
                    pristine_value.and_then(|pv| owned_value_at(pv, &overlay.target)),
                    Some(OwnedValue::Object(fields)) if fields.is_empty()
                ) && matches!(&overlay.value, OwnedValue::Object(fields) if !fields.is_empty())))
        {
            meta.style = "";
        }
        let overlay_foot = overlay.tree.meta().foot_comment();
        if !overlay_foot.is_empty() {
            let mut foot = overlay_foot.to_vec();
            foot.extend(meta.foot_comment().iter().cloned());
            meta = meta.with_head_foot_of(meta.head_comment().to_vec(), foot, &meta);
        }
        let mut overlaid = overlay.tree.clone();
        *overlaid.meta_mut() = meta;
        *target = overlaid;
    }
}

/// Where yq writes the trailing comment of a collection written in block style, which has no line
/// of its own to end in (#4377, #7230). go-yaml's serializer gives a collection's line comment to
/// its *end* event, and its emitter holds a comment it cannot write yet in two slots
/// ([`HeldComments`]) until a later line takes it. That is the comment of a flow collection `-P`
/// turns into block style (#4377), and the comment of a scalar a write replaced with a block
/// collection, which the node keeps (#7230):
///
/// ```text
/// a: [1, 2] # ec           a:                  - 5 # own                  - a: 1
/// b: [3]    # fc    -P ->     - 1             - 6     .[0] = {"a": 1} ->  - 6 # own
/// c: 4      # gc              - 2
///                           b: # ec
///                             - 3
///                           c: 4 # gc
/// ```
///
/// A block sequence item writes the pending comment on its own line: a scalar or an alias at its
/// end (and one with a comment of its own replaces it), a block collection on its dash, as the
/// head comment of its first member (#4231). A block mapping key moves the pending comment aside,
/// and it waits beside the mapping's entries until a value takes it: a scalar with no comment of
/// its own at its end, a block collection on its key's line. A key with a comment of its own
/// (`k: # note`) replaces both. Whatever is held when the document ends is lost. The walk follows
/// the value's order, which is the order the document is written in.
///
/// `pretty` is `-P`, which writes every non-empty collection in block style. Without it a
/// collection written in flow keeps its comment beside its closing bracket, and the walk does not
/// look inside it: its elements are written on its lines.
///
/// Where yq writes the comment on a dash or key line and a collection written in flow (an empty one
/// included) on the next line, at the sequence's indentation (`- # c` / `[1]`, `b: # c` / `{}`),
/// which it cannot read back, succinctly writes the comment beside the collection
/// (docs/compliance/yq/limitations.md).
fn defer_held_line_comments(value: &OwnedValue, tree: &mut CommentTree, pretty: bool) {
    let mut held = HeldComments::default();
    defer_held_line_comments_at(value, tree, pretty, &mut held, 0, false);
}

/// The slots go-yaml's emitter holds a line comment (and, under `-P`, a sequence's trailing
/// collection foot comment, #6334) in until a line takes it, for [`defer_held_line_comments`].
#[derive(Default)]
struct HeldComments {
    /// `emitter.LineComment`: the next line that ends writes it, and a node that brings a comment
    /// of its own replaces it.
    pending: Option<String>,
    /// `emitter.key_line_comment`: the pending comment a block mapping key moved aside, for the
    /// next mapping value that can take it. The next key that finds a pending comment replaces it.
    key: Option<String>,
    /// A foot comment from the last element of a block sequence when that element is itself a
    /// non-empty collection, carried to the next mapping entry line under `-P` (#6334).
    foot: Option<Vec<String>>,
}

/// Whether `value` is a collection with members, the only kind a line comment is held after.
fn is_non_empty_collection(value: &OwnedValue) -> bool {
    match value {
        OwnedValue::Object(members) => !members.is_empty(),
        OwnedValue::Array(items) => !items.is_empty(),
        _ => false,
    }
}

/// Whether `value`, with `tree` for its presentation, is written as a block collection: lines of
/// its own below the line it opens on. An alias is one line, and an empty collection is written
/// `{}` / `[]`.
fn is_written_as_block(value: &OwnedValue, tree: &CommentTree, pretty: bool) -> bool {
    tree.alias_name().is_none()
        && is_non_empty_collection(value)
        && (pretty || tree.style() != "flow")
}

/// Give a collection whose tree has no member trees (a `Leaf`, which a write that changed the
/// node's kind leaves, or a [`CommentTree::Silent`] one, #6880) the childless tree of its kind, with
/// its own metadata, so a held comment can be placed on a member. A member's tree is added only
/// where one is placed; an absent one reads as the empty tree, as every member of either does.
fn unfold_members(tree: &mut CommentTree, value: &OwnedValue) {
    let unfolded = match (&*tree, value) {
        (CommentTree::Leaf(_) | CommentTree::Silent(SilentKind::Array), OwnedValue::Array(_)) => {
            CommentTree::array(tree.meta().clone(), Vec::new())
        }
        (CommentTree::Leaf(_) | CommentTree::Silent(SilentKind::Object), OwnedValue::Object(_)) => {
            CommentTree::object(tree.meta().clone(), IndexMap::new(), IndexMap::new())
        }
        _ => return,
    };
    *tree = unfolded;
}

/// Apply `"double"` style to strings (values and mapping keys) produced by yq's `tostring` of a
/// non-string value (#9492). Runs before explicit metadata writes (`style = ...`), bare-scalar
/// unwrapping, and `-P` style stripping so each overrides or clears `"double"` as yq does.
fn apply_tostring_styles(
    value: &OwnedValue,
    pristine: Option<&OwnedValue>,
    comments: &mut CommentTree,
) {
    if !jq::tostring_style::has_marks() {
        return;
    }
    apply_tostring_styles_at_depth(value, pristine, comments, 0);
}

#[cold]
#[inline(never)]
fn apply_tostring_styles_at_depth(
    value: &OwnedValue,
    pristine: Option<&OwnedValue>,
    comments: &mut CommentTree,
    depth: usize,
) {
    if depth >= succinctly::jq::MAX_VALUE_TREE_DEPTH {
        return;
    }
    match value {
        OwnedValue::String(s) => {
            if jq::tostring_style::is_marked(s)
                && match comments.meta().tag() {
                    None => comments.meta().style.is_empty(),
                    Some(tag) if is_custom_tag(tag) => !matches!(
                        pristine,
                        Some(OwnedValue::String(text)) if go_yaml_resolved_tag(text) == "!!str"
                    ),
                    Some(_) => false,
                }
            {
                comments.meta_mut().style = "double";
            }
        }
        OwnedValue::Array(items) => {
            if !jq::tostring_style::carried_by(value) {
                return;
            }
            let len = items.len();
            if let CommentTree::Array(_, children) = comments {
                if children.len() < len {
                    children.resize_with(len, CommentTree::empty);
                }
            }
            for (i, item) in items.iter().enumerate() {
                if !jq::tostring_style::carried_by(item) {
                    continue;
                }
                let p_item = match pristine {
                    Some(OwnedValue::Array(p)) => p.get(i),
                    _ => None,
                };
                if let Some(child) = comments.item_mut_or_fill(i, len) {
                    apply_tostring_styles_at_depth(item, p_item, child, depth + 1);
                }
            }
        }
        OwnedValue::Object(map) => {
            if !jq::tostring_style::carried_by(value) {
                return;
            }
            for (key, item) in map.iter_stored() {
                if jq::tostring_style::is_marked(key) {
                    comments.mark_key_double_quoted(key.as_str());
                }
                if jq::tostring_style::carried_by(item) {
                    let p_item = match pristine {
                        Some(OwnedValue::Object(p)) => p.get(key.as_str()),
                        _ => None,
                    };
                    if let Some(child) = comments.field_mut_or_insert(key.as_str()) {
                        apply_tostring_styles_at_depth(item, p_item, child, depth + 1);
                    }
                }
            }
        }
        _ => {}
    }
}

/// A fresh [`CommentTree`] carrying only `tostring`-produced `"double"` styles (or stripped for
/// `-P`), for routes without a reconciled document tree (`--slurp`, `--raw-input`).
fn tree_with_tostring_styles(value: &OwnedValue, strip_style: bool) -> CommentTree {
    if !jq::tostring_style::carried_by(value) {
        return CommentTree::empty();
    }
    let mut tree = CommentTree::empty();
    apply_tostring_styles(value, None, &mut tree);
    if strip_style {
        tree = strip_presentation_style(value, &tree);
    }
    tree
}

/// Whether a mapping value takes the comment its key moved aside when it is no block collection
/// (which takes it on the key's line): a scalar with no comment of its own, and an empty collection
/// written in block style. yq writes the comment on the key's line there and the `{}` / `[]` on
/// the next, which it cannot read back; this build writes it beside the `{}` / `[]`, and drops it
/// when the collection has a comment of its own. An alias, a scalar with a comment of its own and
/// a collection written in flow leave it waiting.
fn takes_key_comment(value: &OwnedValue, tree: &CommentTree, pretty: bool) -> bool {
    if tree.alias_name().is_some() {
        return false;
    }
    match value {
        OwnedValue::Object(_) | OwnedValue::Array(_) => pretty || tree.style() != "flow",
        _ => tree.own().is_none(),
    }
}

fn defer_held_line_comments_at(
    value: &OwnedValue,
    tree: &mut CommentTree,
    pretty: bool,
    held: &mut HeldComments,
    depth: usize,
    next_has_key: bool,
) {
    assert_value_tree_depth(depth);
    if !is_written_as_block(value, tree, pretty) {
        // A node that ends its own line: it writes the pending comment there, unless it brings one
        // of its own, which replaces it. Only a sequence item meets a pending comment here, since
        // a mapping key moves it aside first; one written in flow takes it beside its closing
        // bracket (see [`defer_held_line_comments`]).
        if tree.own().is_some() {
            held.pending = None;
        } else if let Some(comment) = held.pending.take() {
            tree.meta_mut().comment = Some(comment);
        }
        return;
    }
    // The comment of a block collection goes with its end event, after its last line. (Read before
    // it is taken: a collapsed collection, which says nothing, stays collapsed.)
    let own = if tree.own().is_some() {
        tree.meta_mut().comment.take()
    } else {
        None
    };
    if held.key.is_some() {
        // A comment a key moved aside can reach a member of a collection that has no tree of its
        // own for them.
        unfold_members(tree, value);
    }
    match (value, &mut *tree) {
        (OwnedValue::Object(members), CommentTree::Object(..)) => {
            let last_idx = members.len().saturating_sub(1);
            for (idx, (key, child)) in members.iter().enumerate() {
                let own_key_comment = tree.key_comment(key).map(str::to_owned);
                if own_key_comment.is_some() {
                    // The key's own comment replaces both held ones.
                    held.pending = None;
                    held.key = None;
                } else if let Some(comment) = held.pending.take() {
                    held.key = Some(comment);
                }
                let CommentTree::Object(_, fields, _) = &mut *tree else {
                    break; // patchcov: coverage tolerate-line reason="unreachable: the match arm above proved the tree is an Object and nothing in the loop changes its variant"
                };
                // A member the tree never saw (one the write added) has nothing to move, but can
                // still take a held comment.
                if held.key.is_some() && !fields.contains_key(key) {
                    fields.insert(key.to_owned(), CommentTree::empty());
                }
                let Some(slot) = fields.get_mut(key) else {
                    continue;
                };
                // A block collection is written on the lines below its key, so the held comment
                // ends the key's line, before any of the collection's own lines. A key's own
                // comment sits in the same `emitter.key_line_comment` slot: a flow collection,
                // alias or commented scalar does not take it, so it moves to `held.key` for a
                // later mapping entry (#8999).
                let is_block = is_written_as_block(child, slot, pretty);
                let mut clear_key = false;
                let on_key = if is_block { held.key.take() } else { None };
                if let Some(comment) = own_key_comment {
                    if !is_block && !takes_key_comment(child, slot, pretty) {
                        held.key = Some(comment);
                        clear_key = true;
                    }
                } else if on_key.is_none() && takes_key_comment(child, slot, pretty) {
                    // A scalar ends its line with the key's held comment, unless it has one of its
                    // own; an empty block collection takes it beside its `{}` / `[]`.
                    if let Some(comment) = held.key.take() {
                        if slot.own().is_none() {
                            slot.meta_mut().comment = Some(comment);
                        }
                    }
                }
                defer_held_line_comments_at(
                    child,
                    slot,
                    pretty,
                    held,
                    depth + 1,
                    next_has_key || idx < last_idx,
                );
                if idx < last_idx {
                    if let Some(foot) = held.foot.take() {
                        if slot.meta().value_foot().is_empty() {
                            *slot.meta_mut() = slot.meta().with_value_foot(foot);
                        }
                    }
                }
                if clear_key {
                    tree.clear_key_comment(key);
                } else if let Some(comment) = on_key {
                    tree.set_key_comment(key, comment);
                }
            }
        }
        (OwnedValue::Array(items), CommentTree::Array(..)) => {
            for (i, child) in items.iter().enumerate() {
                let CommentTree::Array(_, slots) = &mut *tree else {
                    break; // patchcov: coverage tolerate-line reason="unreachable: the match arm above proved the tree is an Array and nothing in the loop changes its variant"
                };
                if i >= slots.len() {
                    // An item the tree never saw (one the write added) has nothing to move, but
                    // can still take a held comment.
                    if held.pending.is_none() && held.key.is_none() {
                        continue;
                    }
                    slots.resize_with(i + 1, CommentTree::empty);
                }
                // A collection item opens on its dash, and the writer puts a comment there as the
                // head comment of the item's first member (#4231).
                if is_written_as_block(child, &slots[i], pretty) {
                    if let Some(comment) = held.pending.take() {
                        head_comment_first_member(&mut slots[i], child, comment);
                    }
                }
                defer_held_line_comments_at(
                    child,
                    &mut slots[i],
                    pretty,
                    held,
                    depth + 1,
                    next_has_key && i + 1 == items.len(),
                );
                // #6334: under `-P`, go-yaml holds the foot of a sequence's last element when that
                // element is a non-empty collection and prints it after the next mapping entry line.
                if pretty
                    && next_has_key
                    && i + 1 == items.len()
                    && is_written_as_block(child, &slots[i], pretty)
                    && !slots[i].meta().foot_comment().is_empty()
                {
                    let head = slots[i].meta().head_comment().to_vec();
                    let foot = slots[i].meta().foot_comment().to_vec();
                    *slots[i].meta_mut() = slots[i].meta().with_head_foot(head, Vec::new());
                    held.foot = Some(foot);
                }
            }
        }
        _ => {}
    }
    if let Some(comment) = own {
        // One slot: a comment held after a nested collection is replaced by the next one that is
        // held, the parent's (`{x: [1] # xi` / `} # ec` writes `ec`, #4377).
        held.pending = Some(comment);
    }
}
/// Prepend `comment` to the head comment of the first member of the non-empty collection `value`
/// (`tree` is its tree), where the writer renders the comment on a collection item's dash line.
fn head_comment_first_member(tree: &mut CommentTree, value: &OwnedValue, comment: String) {
    // A collection with no tree for its members (a collapsed one, #6880, or the `Leaf` a write that
    // changed the node's kind leaves, #7230) gets an empty one for each, as in the full tree.
    unfold_members(tree, value);
    let first = match (tree, value) {
        (CommentTree::Array(_, items), OwnedValue::Array(_)) => {
            if items.is_empty() {
                items.push(CommentTree::empty());
            }
            items.first_mut()
        }
        (CommentTree::Object(_, fields, _), OwnedValue::Object(members)) => {
            match members.keys().next() {
                Some(key) => {
                    if !fields.contains_key(key) {
                        fields.insert(key.to_owned(), CommentTree::empty());
                    }
                    fields.get_mut(key)
                }
                None => None, // patchcov: coverage tolerate-line reason="unreachable: only a non-empty collection, written in block style, is given a held comment on its dash"
            }
        }
        _ => None,
    };
    if let Some(first) = first {
        let mut head = vec![comment];
        head.extend(first.meta().head_comment().iter().cloned());
        let meta = first
            .meta()
            .with_head_foot(head, first.meta().foot_comment().to_vec());
        *first.meta_mut() = meta;
    }
}

/// Recursively clear every node's style (issue #705's `-P` gate) while
/// keeping its comments, anchor marks and tree shape untouched — see the
/// `strip_style` call in [`evaluate_yaml_cursor`].
///
/// Anchors deliberately survive `-P`: real `yq -P '.'` on
/// `a: &x 1\nb: *x\n` still prints `a: &x 1\nb: *x` (verified against the
/// pinned binary). `-P` is documented as `... style = ""`, and anchor/alias
/// syntax is identity, not style (#763).
fn strip_presentation_style(value: &OwnedValue, tree: &CommentTree) -> CommentTree {
    strip_presentation_style_at_depth(value, tree, 0)
}

/// Whether yq's encoder keeps a *quoted* string quoted under `-P` (#3614): the YAML 1.1 bool
/// spellings, in any case (`y`, `Yes`, `ON`, `nO`, ...). `-P` strips every other quoted string to
/// plain unless plain would read back as another type; for these it writes the source's own
/// quote style back (`"yes"` stays double, `'on'` stays single), where a plain `off` stays
/// plain. Captured against yq v4.53.3 over 38 spellings in each source style.
fn is_yaml_11_bool_word(text: &str) -> bool {
    ["y", "yes", "n", "no", "on", "off"]
        .iter()
        .any(|word| text.eq_ignore_ascii_case(word))
}

/// `-P` re-resolves a node's type instead of echoing a core tag that only restates it
/// (`!!str 1` is `"1"`, `!!int 5` is `5`, `!!map` is dropped), and keeps every other tag
/// (`!Ref`, `!!binary`, ...), as yq does (#4078). `!!float` goes the same way: a whole
/// float prints its own `!!float` when it needs one.
///
/// A scalar's tag only ever restates its type; a container's does only when it names its own
/// kind (`restates`: `!!seq` on a sequence, `!!map` on a mapping), so `!!str []` and `!!seq {}`
/// keep theirs (#4088). `!!null` is still dropped from a container, as before.
fn strip_core_tag(meta: NodeMeta, restates: Option<&str>) -> NodeMeta {
    let strip = match (meta.tag(), restates) {
        (Some("!!null"), _) => true,
        (Some(tag), Some(kind)) => tag == kind,
        (Some("!!str" | "!!int" | "!!float" | "!!bool" | "!!map" | "!!seq"), None) => true,
        _ => false,
    };
    if strip {
        meta.with_tag(None)
    } else {
        meta
    }
}

/// Panics past `succinctly::jq::MAX_VALUE_TREE_DEPTH` levels of nesting
/// (#1017) -- unlike its sibling [`reconcile_presentation`], which #1015
/// already guards, this walker over the same `CommentTree` shape had no
/// guard at all. Currently only fed an already-reconciled/bounded tree,
/// so this is defense-in-depth against that call chain changing, not a
/// currently-live independent crash path.
///
/// Walks `value` alongside `tree` (#3614): a node's quoting is kept when its string is a YAML 1.1
/// bool spelling ([`is_yaml_11_bool_word`]), which the tree alone cannot say. A `value` that does
/// not match the tree's shape contributes `null`, so the node's style is stripped as before.
/// Strip a leaf node's stored `AliasTarget` under `-P` out of line (ADR-0025 stack hygiene, #2651).
#[cold]
#[inline(never)]
fn strip_leaf_alias_target(meta: NodeMeta, value: &OwnedValue, depth: usize) -> NodeMeta {
    meta.map_alias_target(false, |ts, ttag| {
        // `probe` carries no `alias_target`, so reusing `depth` recurses at most once.
        let probe = CommentTree::leaf(NodeMeta::empty().with_style(ts).with_tag(ttag));
        let stripped = strip_presentation_style_at_depth(value, &probe, depth);
        (stripped.style(), stripped.meta().tag().map(str::to_string))
    })
}

/// Apply `-P` style/tag stripping to any stored `AliasTarget` on a container node (#2651).
fn strip_container_alias_target(
    meta: NodeMeta,
    is_empty: bool,
    restates: &'static str,
) -> NodeMeta {
    meta.map_alias_target(false, |ts, ttag| {
        let style = if is_empty && ts == "flow" { "flow" } else { "" };
        let tag = ttag.filter(|t| t != "!!null" && t != restates);
        (style, tag)
    })
}

fn strip_presentation_style_at_depth(
    value: &OwnedValue,
    tree: &CommentTree,
    depth: usize,
) -> CommentTree {
    assert_value_tree_depth(depth);
    // A quoted string keeps its quoting when yq's encoder would (a YAML 1.1 bool spelling), and
    // is otherwise remembered as a string, so a spelling that reads back as a timestamp or a
    // number once plain is quoted rather than echoed bare (#3614).
    // A `-p props` string already carries the marker (#7031), and keeps it: yq's props transcode
    // prints a YAML 1.1 bool spelling plain, so no marked string is one.
    let kept_quote = |text: &str, style: &'static str| match style {
        "single" | "double" if is_yaml_11_bool_word(text) => style,
        s if is_quoted_string_style(s) => VALUE_STYLE_STRING,
        _ => "",
    };
    match tree {
        // Nothing in it has a style to strip or a tag to drop.
        CommentTree::Silent(kind) => CommentTree::Silent(*kind),
        CommentTree::Leaf(meta) => {
            let style = match value {
                OwnedValue::String(text) => kept_quote(text, tree.style()),
                // A kind-changed node is a `Leaf` even when it now holds an empty collection,
                // which keeps its one spelling and the comment beside it (#5258).
                OwnedValue::Object(members) if members.is_empty() && tree.style() == "flow" => {
                    "flow"
                }
                OwnedValue::Array(items) if items.is_empty() && tree.style() == "flow" => "flow",
                _ if tree.style() == VALUE_STYLE_UNWRAPPED_TAGGED => VALUE_STYLE_UNWRAPPED_TAGGED,
                _ => "",
            };
            let keeps_tagged_spelling = tagged_spelling(tree.meta(), value)
                .is_some_and(|spelling| !spelling_names_value(spelling, value));
            // #9279: a string's explicit tag is written when its text would not resolve to it,
            // and never beside quotes; a `!!str` one only for a YAML 1.1 bool spelling, and
            // otherwise leaves the node known to be a string.
            // #9286: `!!merge` is kept whatever its text, and an empty string writes the tag
            // alone, except `!!str ""`.
            let tagged_text = match (tree.meta().tag(), value) {
                (Some(tag), OwnedValue::String(text)) if tag != "!!str" || !text.is_empty() => {
                    Some((tag, &**text))
                }
                _ => None,
            };
            let (style, keeps_str_tag) = match tagged_text {
                Some(("!!str", text)) if is_yaml_11_bool_word(text) => (tree.style(), true),
                Some(("!!str", _)) => (VALUE_STYLE_STRING, false),
                Some(_) => ("", false),
                _ => (style, false),
            };
            let next = strip_leaf_alias_target(meta.with_style(style), value, depth);
            // `!!float 0X2A` is text yq cannot compute with, which without its tag would be
            // quoted as a string that reads back as a number (#8594). yq keeps the tag.
            let keeps_number_tag = matches!(
                (tree.meta().tag(), value),
                (Some("!!int" | "!!float"), OwnedValue::String(text))
                    if !matches!(resolve_plain_yq(text), ResolvedScalar::Str)
            );
            CommentTree::leaf(
                if keeps_tagged_spelling || keeps_number_tag || keeps_str_tag {
                    next
                } else {
                    match tagged_text {
                        Some((tag, text)) if tag != "!!str" => {
                            if tag != "!!merge" && go_yaml_resolved_tag(text) == tag {
                                next.with_tag(None)
                            } else {
                                next
                            }
                        }
                        _ => strip_core_tag(next, None),
                    }
                },
            )
        }
        CommentTree::Array(meta, items) => {
            let elements = match value {
                OwnedValue::Array(elements) => Some(elements),
                _ => None,
            };
            let is_empty = elements.is_some_and(|e| e.is_empty());
            // An empty collection has only one spelling, `[]`, so `-P` leaves its flow style (and
            // with it the comment beside it) alone (#4377).
            let style = if is_empty && meta.style == "flow" {
                "flow"
            } else {
                ""
            };
            CommentTree::array(
                strip_core_tag(
                    strip_container_alias_target(meta.with_style(style), is_empty, "!!seq"),
                    Some("!!seq"),
                ),
                items
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let child = elements.and_then(|e| e.get(i)).unwrap_or(&OwnedValue::Null);
                        strip_presentation_style_at_depth(child, v, depth + 1)
                    })
                    .collect(),
            )
        }
        CommentTree::Object(meta, fields, key_comments) => {
            let members = match value {
                OwnedValue::Object(members) => Some(members),
                _ => None,
            };
            let is_empty = members.is_some_and(|m| m.is_empty());
            let style = if is_empty && meta.merge_record().is_none() && meta.style == "flow" {
                "flow"
            } else {
                ""
            };
            CommentTree::object(
                strip_core_tag(
                    strip_container_alias_target(
                        meta.with_style(style).with_merge_block_style(),
                        is_empty,
                        "!!map",
                    ),
                    Some("!!map"),
                ),
                fields
                    .iter()
                    .map(|(k, v)| {
                        let child = members.and_then(|m| m.get(k)).unwrap_or(&OwnedValue::Null);
                        (
                            k.clone(),
                            strip_presentation_style_at_depth(child, v, depth + 1),
                        )
                    })
                    .collect(),
                key_comments
                    .iter()
                    .map(|(k, key_meta)| {
                        // A quoted key spelled as a YAML 1.1 bool keeps its quoting too.
                        // `!!str yes: v` keeps its tag the same way (#4088). Under any other tag
                        // the quotes go (#9279).
                        let kept = (key_meta.is_str_tagged()
                            || (key_meta.is_quoted() && !key_meta.is_tagged()))
                            && is_yaml_11_bool_word(k);
                        (
                            k.clone(),
                            if kept {
                                key_meta.clone()
                            } else {
                                key_meta.with_style_stripped_for(k)
                            },
                        )
                    })
                    .collect(),
            )
        }
    }
}

mod result_writer;
use result_writer::*;

mod emit_yaml;
use emit_yaml::*;

/// Parse a `--argjson` value into an `OwnedValue`.
///
/// #2052: validated by [`validate::validate_jq_lenient`] -- this crate's own
/// RFC 8259 validator in jq's accept-set -- then materialized through the
/// *same* `JsonIndex` + `to_owned_canonicalizing_numbers_at_depth` pair
/// `parse_input`'s own `--input-format json` arm uses. Before that it was
/// `serde_json::from_str` with a retry against `jq_runner`'s text-rewriting
/// normalizer chain; see `jq_runner::parse_json_value` for why the chain
/// went away.
///
/// Materializing the way yq's own JSON input already does, rather than
/// through `serde_json::Value`, is what keeps this function's #978
/// convention intact now that the normalized copy it used to reparse no
/// longer exists: `--argjson` still discards a number literal's source
/// spelling (`1.500` -> `1.5`, `1.0` -> `1`) exactly as `-p json` does, and
/// still does *not* preserve it the way `succinctly jq`'s own `--argjson`
/// does (#1058 fixed fidelity for jq mode deliberately, not for yq -- real
/// mikefarah/yq has no `--argjson` flag at all, so there is no oracle to
/// match on fidelity, and yq's `--input-format json` path discards it on
/// purpose). It also brings the stray-comma rejection that materializer
/// already carries (`[1,]`, `[,]`, #2262/#2781) to this flag for free,
/// where `serde_json` was previously the only thing refusing them.
///
/// A magnitude-overflowing literal (`--argjson x 1e400`) stays rejected,
/// which `serde_json`'s own "number out of range" used to provide for free
/// and [`has_non_finite_number`] now provides deliberately. **This is the
/// half of #2052 where the two modes part company** (ADR-0018 rule 2 -- the
/// mode decides): jq 1.7.1 accepts `1e400` as `1E+400`, so jq mode now does
/// too, but real yq's own JSON input path refuses it
/// (`printf '{"a":1e400}' | yq -p json '.a'` is
/// `strconv.ParseFloat: parsing "1e400": value out of range`, v4.53.3), and
/// this materializer has nowhere to put an infinity: YAML output would
/// render `.inf` -- which real yq then cannot read back
/// (`yq -o=json` on `.inf` is `strconv.ParseFloat: parsing ".inf": invalid
/// syntax`) -- and `-o=json` printed a silent `null` until #6867, exactly the
/// outcome #1095 added the serde gate to prevent.
fn parse_json_value(s: &str) -> Result<OwnedValue> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(OwnedValue::Null);
    }
    // A bare trailing dot (`5.`) is read, as the `-p json` reader reads it (#6063).
    validate::Validator::new(s.as_bytes())
        .jq_lenient()
        .validate()
        .map_err(|e| anyhow::anyhow!("invalid JSON: {s}: {e}"))?;
    let index = JsonIndex::build(s.as_bytes());
    let cursor = index.root(s.as_bytes());
    let value = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
        .map_err(|e| anyhow::anyhow!("invalid JSON: {s}: {e}"))?;
    if has_non_finite_number(&value) {
        return Err(anyhow::anyhow!("invalid JSON: {s}: number out of range"));
    }
    Ok(value)
}

/// Whether `value` holds a number too large for `f64` to represent, at any
/// depth (#2052).
///
/// The acceptance half of `parse_json_value`'s overflow rule above: an
/// `f64` that came from a literal is non-finite only if that literal
/// overflowed. jq's own non-finite spellings (`nan`, `NaN5`, `Infinity`,
/// `-inf`), which the shared lenient validator admits since #2877, never
/// get this far -- `to_owned_canonicalizing_numbers_at_depth` refuses them
/// at the arm they reach, so this stays the overflow check it was. A
/// leading `+` (`+1`) is finite and *is* admitted, consistent with the
/// `007`/`.5` this flag already takes under #2052's `-p json` mirroring
/// convention; real yq has no `--argjson` at all, so there is no oracle
/// either way. Checked over the materialized value rather than the source
/// text because the overflow is a property of the conversion, not of the
/// spelling -- `1e400`, `-1e400` and `1e400000000000` are all different
/// texts and one outcome.
fn has_non_finite_number(value: &OwnedValue) -> bool {
    match value {
        OwnedValue::Float(f) => !f.is_finite(),
        OwnedValue::Array(items) => items.iter().any(has_non_finite_number),
        OwnedValue::Object(map) => map.values().any(has_non_finite_number),
        _ => false,
    }
}

/// Parse variables from command line arguments.
fn parse_variables(args: &YqCommand) -> Result<EvalContext> {
    let mut context = EvalContext::default();

    // Process --arg (string values)
    for chunk in args.arg.chunks(2) {
        if chunk.len() == 2 {
            let name = chunk[0].clone();
            let value = OwnedValue::String(chunk[1].clone().into());
            context.named.insert(name, value);
        }
    }

    // Process --argjson (JSON values)
    for chunk in args.argjson.chunks(2) {
        if chunk.len() == 2 {
            let name = chunk[0].clone();
            let value = parse_json_value(&chunk[1])
                .with_context(|| format!("invalid JSON for --argjson {name}"))?;
            context.named.insert(name, value);
        }
    }

    Ok(context)
}

/// Build the `$ARGS` special variable (`{named, positional}`), mirroring
/// `jq_runner::build_args_var`.
///
/// yq has no positional-argument flags (`--args`/`--jsonargs`), so `positional`
/// is always an empty array; `named` carries the `--arg`/`--argjson` values.
fn build_args_var(context: &EvalContext) -> OwnedValue {
    let mut args_obj = IndexMap::new();
    args_obj.insert(
        "named".to_string(),
        OwnedValue::Object(context.named.clone().into()),
    );
    args_obj.insert("positional".to_string(), OwnedValue::array());
    OwnedValue::Object(args_obj.into())
}

/// Whether `expr` mentions the `split_doc` builtin anywhere.
///
/// Decides whether output uses per-result document separators.
///
/// Was 199 lines of hand-written traversal, exhaustive over `Expr` but ending
/// its inner `Builtin` match in `_ => false` -- so twelve sub-expression-
/// carrying builtins were treated as leaves and `split_doc` hidden inside one
/// of them went unreported. `jq::walk::builtin_kids` has no wildcard arm, so
/// that class of miss is now a compile error rather than a silent wrong
/// answer (#1309).
fn contains_split_doc(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::SplitDoc))
}

/// yq's `eval` (`e`) and `eval-all` (`ea`) subcommands (#7040).
///
/// cobra takes the first positional argument as the subcommand when it names one, wherever the
/// flags stand around it (`yq -n e 1`, `yq e -n 2`), and only the first (`yq .a e d.yaml` reads
/// `e` as a file). `eval` is the root command's own behaviour, so the word is dropped; `eval-all`
/// also evaluates once over every document, as `--eval-all` does. The word is case-sensitive.
fn resolve_subcommand(args: &mut YqCommand) {
    let all_at_once = match args.filter.as_deref() {
        Some("e" | "eval") => false,
        Some("ea" | "eval-all") => true,
        _ => return,
    };
    args.eval_all |= all_at_once;
    // The next positional is the expression, or the first file when there is none to take.
    args.filter = (!args.files.is_empty()).then(|| args.files.remove(0));
}

/// Whether yq reads `path` as a file when it decides what its first positional argument is: it
/// exists (a symlink is followed) and is not a directory (`maybeFile`, `cmd/utils.go`).
fn names_a_file(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| !meta.is_dir())
}

/// yq's `processArgs` (#7027): which positional arguments are the expression and which are files.
///
/// With neither `--expression` nor `--from-file`, the first positional is looked up on the file
/// system, because yq lets the expression be left out:
///
/// - a name that ends in `.yq` and is a file holds the expression (`yq x.yq d.yaml`);
/// - `-` and any other file are inputs, and the expression is `.` (`yq d.yaml`);
/// - anything else, including a directory, is the expression.
///
/// An empty `--expression` is no `--expression`, as in yq.
fn resolve_positionals(args: &mut YqCommand) {
    if args.expression.as_deref() == Some("") {
        args.expression = None;
    }
    if args.from_file.is_some() || args.expression.is_some() {
        return;
    }
    let Some(first) = args.filter.clone() else {
        return;
    };
    if first.ends_with(".yq") && names_a_file(&first) {
        // The rest are inputs: `from_file` makes the next positional the first of them.
        args.from_file = Some(std::path::PathBuf::from(first));
        args.filter = (!args.files.is_empty()).then(|| args.files.remove(0));
    } else if first == "-" || names_a_file(&first) {
        // An empty expression is `.`, and every positional is a file.
        args.expression = Some(String::new());
    }
}

/// Get input files from arguments.
fn get_input_files(args: &YqCommand) -> Vec<String> {
    // When --from-file is used, the 'filter' field becomes the first input file
    // because the filter comes from a file instead of command line
    let mut files = Vec::new();

    if args.from_file.is_some() || args.expression.is_some() {
        // When --from-file or --expression (#7025) is used, the first positional arg (if any) is an
        // input file
        if let Some(ref first_file) = args.filter {
            files.push(first_file.clone());
        }
    }

    // Add remaining files
    files.extend(args.files.iter().cloned());

    files
}

/// Collapse a top-level `Partial(prefix, Error|Break)` into a bare
/// `Error`/`Break`, discarding `prefix`. Real yq streams nothing before a
/// top-level error/break (#2392) — `evaluate_yaml_cursor` and
/// `query_result_to_owned_values` apply the identical rule by merging into
/// their existing `Error`/`Break` match arms directly, but the M2 streaming
/// path (`stream_cursor!` below) has no match statement to merge into, so
/// this collapses the result before it reaches `produces_output()`/
/// `stream_yaml`/`stream_json`. `Halt` keeps its prefix (jq's own `halt`
/// contract, #791/#1897) and passes through unchanged.
fn discard_yq_partial_prefix<V: DocumentValue>(result: GenericResult<V>) -> GenericResult<V> {
    match result {
        GenericResult::Partial(_, jq::Control::Error(e)) => GenericResult::Error(e),
        GenericResult::Partial(_, jq::Control::Break(label)) => GenericResult::Break(label),
        other => other,
    }
}

/// What a streamed query's branches answered, in order (#5283): the one result of a query that is
/// not a comma (no allocation, this is the per-document hot path), or those of a top-level comma.
enum BranchResults<V: DocumentValue> {
    One(Option<GenericResult<V>>),
    Many(std::vec::IntoIter<GenericResult<V>>),
}

impl<V: DocumentValue> Iterator for BranchResults<V> {
    type Item = GenericResult<V>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::One(result) => result.take(),
            Self::Many(results) => results.next(),
        }
    }
}

/// An array of document nodes (#3475) that fails to decode is the failure, and prints nothing.
///
/// The streamers write each node as they read it, so a scalar that fails to decode (`"x\q"`), a
/// complex key that collides with another after its display form, or a node past the depth limit
/// would be found with the array already half written. The owned route this replaces found all
/// three before it wrote a byte; [`validate_streamed_cursors`] is that walk, instantiated to build nothing, which goes past the
/// evaluator's depth limit while the stack has room (#8513).
/// Every element of an [`is_array_of_nodes`] array is a cursor of a `from_cursors` source, so
/// gathering them copies pointers (the `select` ran while the array was built). Were that to fail,
/// the streamer gathers the same elements the same way before it writes a byte, so the failure is
/// its to report and there is nothing here to validate.
fn validated_array_of_nodes<V: DocumentValue>(result: GenericResult<V>) -> GenericResult<V> {
    if let GenericResult::LazySeq(seq) = &result {
        // #8444: a slice's cursors are read in place, where a drained copy holds them again.
        if let Some(nodes) = seq.slice_cursors() {
            if let Err(error) = validate_streamed_cursors::<YqSemantics, _>(nodes) {
                return GenericResult::Error(error);
            }
            return result;
        }
        if let Ok(items) = seq.as_ref().clone().drain_atomic() {
            let nodes = items.iter().filter_map(|item| match item {
                LazyElem::Cursor(node) => Some(node),
                _ => None,
            });
            if let Err(error) = validate_streamed_cursors::<YqSemantics, _>(nodes) {
                return GenericResult::Error(error);
            }
        }
    }
    result
}

/// Evaluate each of `branches` against `cursor` and collapse a partial failure the way a lone
/// query does (#2392).
///
/// A comma that fails in any branch prints nothing for the others (#2392, #4856), so the first
/// failed branch is the only result streamed and its diagnostic is the whole output. That covers a
/// failure the evaluation raised; one found while a later branch streams (an undecodable scalar)
/// comes after the earlier branches were written, as it does for `.[]`.
fn stream_branch_results<C: DocumentCursor + Copy>(
    branches: &[&Expr],
    cursor: C,
    validate_nodes: bool,
) -> BranchResults<C::Value> {
    let eval = |branch: &Expr| {
        // #8444: a slice alone is the sequence of its element nodes, and atomic like an array of
        // nodes (#3475), so each is checked before the first byte is written.
        if validate_nodes {
            if let Some(nodes) = eval_yq_slice_of_nodes(branch, cursor) {
                return validated_array_of_nodes(nodes);
            }
        }
        let result =
            discard_yq_partial_prefix(eval_with_cursor_using::<YqSemantics, _>(branch, cursor));
        // #3475: an array of nodes reads its elements for the first time while they stream, and an
        // array is atomic, so each is checked before the first byte is written.
        if validate_nodes {
            validated_array_of_nodes(result)
        } else {
            result
        }
    };
    if let [only] = branches {
        return BranchResults::One(Some(eval(only)));
    }
    // #8522: settle any `LazySeq` branch (such as `map(...)`) before checking `is_failure()`
    // so a later branch that raises while draining (`a, map(.x.y)`) suppresses earlier branches
    // of the same document too, matching yq without touching the single-branch hot path above.
    let mut results: Vec<_> = branches
        .iter()
        .map(|branch| eval(branch).settle_lazy_seq())
        .collect();
    if let Some(at) = results.iter().position(GenericResult::is_failure) {
        results = vec![results.swap_remove(at)];
    }
    BranchResults::Many(results.into_iter())
}

/// A document's results with each one's document and file index, as yq's printer reads them to
/// place its `---` separators (ADR-0030 P3b, #2427), for a filter whose results may or may not be
/// nodes of the input document (`.a, "x"`, `.z // "x"`).
///
/// The results are the ones [`stream_branch_results`] would answer for the whole program, by the
/// sink route that knows each one's origin as it is pushed: a failure is the document's only
/// result (#2392), a lazy sequence is settled first when there are several (#8522), and a halt
/// ends the results it follows.
fn results_with_origins<C: DocumentCursor + Copy>(
    expr: &Expr,
    cursor: C,
) -> (
    BranchResults<C::Value>,
    std::vec::IntoIter<jq::ResultOrigin>,
) {
    let (results, origins) = generic_results_with_origins(expr, cursor);
    (
        BranchResults::Many(results.into_iter()),
        origins.into_iter(),
    )
}

/// [`results_with_origins`]'s results and origins, for either output route. A failure or a halt
/// has no origin, so the origins can be fewer than the results.
fn generic_results_with_origins<C: DocumentCursor + Copy>(
    expr: &Expr,
    cursor: C,
) -> (Vec<GenericResult<C::Value>>, Vec<jq::ResultOrigin>) {
    let mut results = Vec::new();
    let mut origins = Vec::new();
    let control = jq::eval_each_with_cursor_and_origins(expr, cursor, &mut |result, origin| {
        results.push(result);
        origins.push(origin);
        true
    });
    let failed = |result| (vec![result], Vec::new());
    let halt = match control {
        None => None,
        Some(jq::Control::Error(e)) => return failed(GenericResult::Error(e)),
        Some(jq::Control::Break(label)) => return failed(GenericResult::Break(label)),
        Some(jq::Control::Halt(code)) => Some(code),
    };
    if results.len() > 1 {
        let mut settled = Vec::with_capacity(results.len());
        for result in results {
            let result = result.settle_lazy_seq();
            match result {
                GenericResult::Error(_) | GenericResult::Break(_) => return failed(result),
                GenericResult::Halt(code) => {
                    origins.truncate(settled.len());
                    settled.push(GenericResult::Halt(code));
                    return (settled, origins);
                }
                other => settled.push(other),
            }
        }
        results = settled;
    }
    if let Some(code) = halt {
        results.push(GenericResult::Halt(code));
    }
    (results, origins)
}

/// How [`DomOrigins`] tracks per-result origins for a file (#2427, #9474).
#[derive(Clone, Copy, PartialEq, Eq)]
enum DomOriginsMode {
    /// Ordinary stdout YAML run (#2427): only separates `---`, so document 0 of file 0 needs no
    /// per-result tracking (its results all compare as `(0, 0)`).
    SeparatorsOnly,
    /// `--split-exp` over a filter whose results are all nodes of the input document (#9474):
    /// records each non-empty document's real `local_document` index without running the
    /// origin-tracking evaluator.
    LocalOnly,
    /// `--split-exp` over a filter that may mix document nodes and fresh values (#9474): reads
    /// every result's `(document, file, detached)` origin, including document 0 of file 0.
    AllDocuments,
}

/// The DOM route's share of ADR-0030 P3b (#2427): while a file is evaluated, each document's
/// results' origins, in the order of its results.
struct DomOrigins {
    file: usize,
    mode: DomOriginsMode,
    /// The documents' origins, filed so far.
    origins: FileOrigins,
    /// Reusable scratch buffer holding the last evaluation's origins before
    /// [`file_dom_origins`] commits them into `origins`.
    last: Vec<jq::ResultOrigin>,
    /// Whether `last` was populated by the current document's evaluation.
    has_last: bool,
}

/// Tag byte for a document whose origins were not read (`None`).
const ORIGIN_TAG_ABSENT: u8 = 0;
/// Tag byte for a document with zero results.
const ORIGIN_TAG_EMPTY: u8 = 1;
/// Prefix tags `0x80..=0xBF` add `1..=64` to the decoder's `cur_doc`.
const ORIGIN_TAG_SKIP_BASE: u8 = 0x80;
const ORIGIN_TAG_SKIP_MAX: u8 = 0xBF;
/// Prefix tag followed by a LEB128 `usize` setting `cur_doc` directly.
const ORIGIN_TAG_SET_DOC: u8 = 0xC0;
/// LEB128 `len` results, all with origin `(0, 0)`.
const ORIGIN_TAG_ALL_ZERO: u8 = 0xC1;
/// LEB128 `len` results, all with origin `(local_doc, file)`.
const ORIGIN_TAG_ALL_LOCAL: u8 = 0xC2;
/// LEB128 `len` followed by `len.div_ceil(8)` LSB-first bitmask bytes
/// (bit 1 = `(local_doc, file)`, bit 0 = `(0, 0)`).
const ORIGIN_TAG_BITMASK: u8 = 0xC3;
/// LEB128 `len` results stored verbatim in `FileOrigins::extra` (lossless fallback).
const ORIGIN_TAG_EXTRA: u8 = 0xC4;
/// Inline tag (`2..=127`) + LEB128 `count` consecutive documents sharing that tag.
const ORIGIN_TAG_REPEAT: u8 = 0xC5;

fn write_origin_varint(out: &mut Vec<u8>, mut value: usize) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn read_origin_varint(bytes: &mut &[u8]) -> Option<usize> {
    let mut value = 0usize;
    let mut shift = 0u32;
    loop {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        if shift >= usize::BITS {
            return None;
        }
        value |= ((byte & 0x7f) as usize) << shift;
        if (byte & 0x80) == 0 {
            return Some(value);
        }
        shift += 7;
    }
}

/// Compact byte-stream encoding of every result's origin across one file's documents (#2427,
/// #8940).
///
/// Most results in document `d` of file `f` have origin either `(0, 0)` (fresh/detached) or
/// `(d, f)` (a node of that document). Documents with 1..=6 such results pack into a single tag
/// byte `2..=127` (`(1 << len) | mask`), and consecutive documents sharing the same inline tag
/// run-length encode (`tail_run` / `ORIGIN_TAG_REPEAT`), keeping 600k-document streams to 0–1 MB
/// instead of 24–40 MB. Any non-standard `(document, file)` pair or `usize` index beyond `u32`
/// is preserved losslessly with no truncation.
struct FileOrigins {
    file: usize,
    bytes: Vec<u8>,
    extra: Vec<jq::ResultOrigin>,
    /// Next `local_document` that continues without a jump prefix (valid while `!next_doc_overflow`).
    next_doc: usize,
    /// Trailing run count of consecutive documents sharing `tail_tag` (`0` = no active run).
    tail_count: usize,
    /// Inline tag (`2..=127`) for the trailing run when `tail_count > 0`.
    tail_tag: u8,
    /// Set after recording `local_document == usize::MAX` so the next document emits `SET_DOC`.
    next_doc_overflow: bool,
}

const _: () = assert!(core::mem::size_of::<FileOrigins>() <= 80);

impl Default for FileOrigins {
    fn default() -> Self {
        Self::new(0)
    }
}

impl FileOrigins {
    fn new(file: usize) -> Self {
        Self {
            file,
            bytes: Vec::new(),
            extra: Vec::new(),
            next_doc: 0,
            tail_count: 0,
            tail_tag: 0,
            next_doc_overflow: false,
        }
    }

    fn advance_next_doc(&mut self, local_document: usize) {
        match local_document.checked_add(1) {
            Some(next) => {
                self.next_doc = next;
                self.next_doc_overflow = false;
            }
            None => {
                self.next_doc = 0;
                self.next_doc_overflow = true;
            }
        }
    }

    fn inline_tag(&self, local_document: usize, origins: &[jq::ResultOrigin]) -> Option<u8> {
        let len = origins.len();
        if len == 0 || len > 6 {
            return None;
        }
        let mut mask = 0u8;
        for (i, origin) in origins.iter().enumerate() {
            if origin.detached && origin.document == 0 && origin.file == 0 {
                // bit stays 0 -> fresh/detached (0, 0, detached: true)
            } else if !origin.detached
                && origin.document == local_document
                && origin.file == self.file
            {
                mask |= 1u8 << i;
            } else {
                return None;
            }
        }
        Some((1u8 << len) | mask)
    }

    fn flush_tail_run(&mut self) {
        let count = core::mem::take(&mut self.tail_count);
        let tag = self.tail_tag;
        match count {
            0 => {}
            1 => self.bytes.push(tag),
            2 => {
                self.bytes.push(tag);
                self.bytes.push(tag);
            }
            _ => {
                self.bytes.push(ORIGIN_TAG_REPEAT);
                self.bytes.push(tag);
                write_origin_varint(&mut self.bytes, count);
            }
        }
    }

    fn emit_doc_jump(&mut self, local_document: usize) {
        if let Some(skip) = (!self.next_doc_overflow)
            .then(|| local_document.checked_sub(self.next_doc))
            .flatten()
            .filter(|skip| (1..=64).contains(skip))
        {
            self.bytes.push(ORIGIN_TAG_SKIP_BASE + (skip - 1) as u8);
            return;
        }
        self.bytes.push(ORIGIN_TAG_SET_DOC);
        write_origin_varint(&mut self.bytes, local_document);
    }

    fn push_inline_tag(&mut self, local_document: usize, tag: u8) {
        if !self.next_doc_overflow && self.next_doc == local_document {
            self.advance_next_doc(local_document);
            if self.tail_count > 0 && self.tail_tag == tag {
                self.tail_count += 1;
                return;
            }
            self.flush_tail_run();
            self.tail_tag = tag;
            self.tail_count = 1;
            return;
        }
        self.flush_tail_run();
        self.emit_doc_jump(local_document);
        self.advance_next_doc(local_document);
        self.tail_tag = tag;
        self.tail_count = 1;
    }

    fn prepare_non_inline(&mut self, local_document: usize) {
        self.flush_tail_run();
        if self.next_doc_overflow || self.next_doc != local_document {
            self.emit_doc_jump(local_document);
        }
        self.advance_next_doc(local_document);
    }

    fn push_all_zero(&mut self, local_document: usize, len: usize) {
        if len == 0 {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_EMPTY);
        } else if len <= 6 {
            self.push_inline_tag(local_document, 1u8 << len);
        } else {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_ALL_ZERO);
            write_origin_varint(&mut self.bytes, len);
        }
    }

    fn push_all_local(&mut self, local_document: usize, len: usize) {
        if len == 0 {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_EMPTY);
        } else if len <= 6 {
            self.push_inline_tag(local_document, (1u8 << len) | ((1u8 << len) - 1));
        } else {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_ALL_LOCAL);
            write_origin_varint(&mut self.bytes, len);
        }
    }

    fn push_document(&mut self, local_document: usize, origins: Option<&[jq::ResultOrigin]>) {
        let Some(slice) = origins else {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_ABSENT);
            return;
        };
        if slice.is_empty() {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_EMPTY);
            return;
        }
        if let Some(tag) = self.inline_tag(local_document, slice) {
            self.push_inline_tag(local_document, tag);
            return;
        }
        self.prepare_non_inline(local_document);
        let len = slice.len();
        let is_zero = |o: &jq::ResultOrigin| o.detached && o.document == 0 && o.file == 0;
        let is_local = |o: &jq::ResultOrigin| {
            !o.detached && o.document == local_document && o.file == self.file
        };
        if slice.iter().all(is_zero) {
            self.bytes.push(ORIGIN_TAG_ALL_ZERO);
            write_origin_varint(&mut self.bytes, len);
        } else if slice.iter().all(is_local) {
            self.bytes.push(ORIGIN_TAG_ALL_LOCAL);
            write_origin_varint(&mut self.bytes, len);
        } else if slice.iter().all(|o| is_zero(o) || is_local(o)) {
            self.bytes.push(ORIGIN_TAG_BITMASK);
            write_origin_varint(&mut self.bytes, len);
            let start = self.bytes.len();
            self.bytes.resize(start + len.div_ceil(8), 0);
            for (i, o) in slice.iter().enumerate() {
                if is_local(o) {
                    self.bytes[start + (i >> 3)] |= 1u8 << (i & 7);
                }
            }
        } else {
            self.bytes.push(ORIGIN_TAG_EXTRA);
            write_origin_varint(&mut self.bytes, len);
            self.extra.extend_from_slice(slice);
        }
    }

    fn iter(&self) -> FileOriginsIter<'_> {
        FileOriginsIter {
            file: self.file,
            bytes: &self.bytes,
            extra: &self.extra,
            cur_doc: 0,
            active_count: 0,
            active_tag: 0,
            tail_count: self.tail_count,
            tail_tag: self.tail_tag,
        }
    }

    #[cfg(test)]
    fn heap_bytes(&self) -> usize {
        self.bytes.capacity() + self.extra.capacity() * core::mem::size_of::<jq::ResultOrigin>()
    }
}

enum DocOriginsKind<'a> {
    Inline {
        mask: u8,
        index: u8,
        len: u8,
    },
    AllZero {
        remaining: usize,
    },
    AllLocal {
        remaining: usize,
    },
    Bitmask {
        bytes: &'a [u8],
        index: usize,
        len: usize,
    },
    Extra(core::slice::Iter<'a, jq::ResultOrigin>),
}

/// Iterator over one document's decoded [`jq::ResultOrigin`] values.
struct DocOrigins<'a> {
    local_doc: usize,
    file: usize,
    kind: DocOriginsKind<'a>,
}

impl Iterator for DocOrigins<'_> {
    type Item = jq::ResultOrigin;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.kind {
            DocOriginsKind::Inline { mask, index, len } => {
                if *index >= *len {
                    return None;
                }
                let local = (*mask & (1u8 << *index)) != 0;
                *index += 1;
                Some(if local {
                    jq::ResultOrigin {
                        document: self.local_doc,
                        file: self.file,
                        detached: false,
                    }
                } else {
                    FRESH_RESULT
                })
            }
            DocOriginsKind::AllZero { remaining } => {
                if *remaining == 0 {
                    return None;
                }
                *remaining -= 1;
                Some(FRESH_RESULT)
            }
            DocOriginsKind::AllLocal { remaining } => {
                if *remaining == 0 {
                    return None;
                }
                *remaining -= 1;
                Some(jq::ResultOrigin {
                    document: self.local_doc,
                    file: self.file,
                    detached: false,
                })
            }
            DocOriginsKind::Bitmask { bytes, index, len } => {
                if *index >= *len {
                    return None;
                }
                let local = (bytes[*index >> 3] & (1u8 << (*index & 7))) != 0;
                *index += 1;
                Some(if local {
                    jq::ResultOrigin {
                        document: self.local_doc,
                        file: self.file,
                        detached: false,
                    }
                } else {
                    FRESH_RESULT
                })
            }
            DocOriginsKind::Extra(iter) => iter.next().copied(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.len();
        (len, Some(len))
    }
}

impl ExactSizeIterator for DocOrigins<'_> {
    fn len(&self) -> usize {
        match &self.kind {
            DocOriginsKind::Inline { index, len, .. } => (*len - *index) as usize,
            DocOriginsKind::AllZero { remaining } | DocOriginsKind::AllLocal { remaining } => {
                *remaining
            }
            DocOriginsKind::Bitmask { index, len, .. } => *len - *index,
            DocOriginsKind::Extra(iter) => iter.len(),
        }
    }
}

/// Sequential decoder over the documents recorded in a [`FileOrigins`].
struct FileOriginsIter<'a> {
    file: usize,
    bytes: &'a [u8],
    extra: &'a [jq::ResultOrigin],
    cur_doc: usize,
    active_count: usize,
    active_tag: u8,
    tail_count: usize,
    tail_tag: u8,
}

impl<'a> FileOriginsIter<'a> {
    fn decode_inline(&self, local_doc: usize, tag: u8) -> DocOrigins<'a> {
        let len = 7 - tag.leading_zeros() as u8;
        let mask = tag & ((1u8 << len) - 1);
        DocOrigins {
            local_doc,
            file: self.file,
            kind: DocOriginsKind::Inline {
                mask,
                index: 0,
                len,
            },
        }
    }
}

impl<'a> Iterator for FileOriginsIter<'a> {
    type Item = Option<DocOrigins<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.active_count > 0 {
            let doc = self.cur_doc;
            self.cur_doc = self.cur_doc.wrapping_add(1);
            self.active_count -= 1;
            return Some(Some(self.decode_inline(doc, self.active_tag)));
        }

        while let Some((&tag, rest)) = self.bytes.split_first() {
            self.bytes = rest;
            match tag {
                ORIGIN_TAG_SKIP_BASE..=ORIGIN_TAG_SKIP_MAX => {
                    let skip = (tag - ORIGIN_TAG_SKIP_BASE) as usize + 1;
                    self.cur_doc = self.cur_doc.wrapping_add(skip);
                }
                ORIGIN_TAG_SET_DOC => {
                    self.cur_doc = read_origin_varint(&mut self.bytes)?;
                }
                ORIGIN_TAG_ABSENT => {
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(None);
                }
                ORIGIN_TAG_EMPTY => {
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: 0,
                        file: self.file,
                        kind: DocOriginsKind::AllZero { remaining: 0 },
                    }));
                }
                2..=127 => {
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(self.decode_inline(doc, tag)));
                }
                ORIGIN_TAG_REPEAT => {
                    let (&inline_tag, rest) = self.bytes.split_first()?;
                    self.bytes = rest;
                    let count = read_origin_varint(&mut self.bytes)?;
                    if count == 0 {
                        continue;
                    }
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    if count > 1 {
                        self.active_tag = inline_tag;
                        self.active_count = count - 1;
                    }
                    return Some(Some(self.decode_inline(doc, inline_tag)));
                }
                ORIGIN_TAG_ALL_ZERO => {
                    let len = read_origin_varint(&mut self.bytes)?;
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: doc,
                        file: self.file,
                        kind: DocOriginsKind::AllZero { remaining: len },
                    }));
                }
                ORIGIN_TAG_ALL_LOCAL => {
                    let len = read_origin_varint(&mut self.bytes)?;
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: doc,
                        file: self.file,
                        kind: DocOriginsKind::AllLocal { remaining: len },
                    }));
                }
                ORIGIN_TAG_BITMASK => {
                    let len = read_origin_varint(&mut self.bytes)?;
                    let nbytes = len.div_ceil(8);
                    if self.bytes.len() < nbytes {
                        return None;
                    }
                    let (mask_bytes, rest) = self.bytes.split_at(nbytes);
                    self.bytes = rest;
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: doc,
                        file: self.file,
                        kind: DocOriginsKind::Bitmask {
                            bytes: mask_bytes,
                            index: 0,
                            len,
                        },
                    }));
                }
                ORIGIN_TAG_EXTRA => {
                    let len = read_origin_varint(&mut self.bytes)?;
                    if self.extra.len() < len {
                        return None;
                    }
                    let (slice, rest) = self.extra.split_at(len);
                    self.extra = rest;
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: doc,
                        file: self.file,
                        kind: DocOriginsKind::Extra(slice.iter()),
                    }));
                }
                _ => return None,
            }
        }

        if self.tail_count > 0 {
            let doc = self.cur_doc;
            self.cur_doc = self.cur_doc.wrapping_add(1);
            self.tail_count -= 1;
            return Some(Some(self.decode_inline(doc, self.tail_tag)));
        }

        None
    }
}

thread_local! {
    static DOM_ORIGINS: core::cell::RefCell<Option<DomOrigins>> =
        const { core::cell::RefCell::new(None) };
}

/// Collects [`DomOrigins`] for one file until dropped.
#[must_use]
struct DomOriginsScope;

impl DomOriginsScope {
    fn enter(file: usize) -> Self {
        Self::enter_mode(file, DomOriginsMode::SeparatorsOnly)
    }

    fn enter_local(file: usize) -> Self {
        Self::enter_mode(file, DomOriginsMode::LocalOnly)
    }

    fn enter_all(file: usize) -> Self {
        Self::enter_mode(file, DomOriginsMode::AllDocuments)
    }

    fn enter_mode(file: usize, mode: DomOriginsMode) -> Self {
        DOM_ORIGINS.with(|origins| {
            *origins.borrow_mut() = Some(DomOrigins {
                file,
                mode,
                origins: FileOrigins::new(file),
                last: Vec::new(),
                has_last: false,
            });
        });
        Self
    }

    /// The origins of each document of the file with results.
    fn take_documents() -> FileOrigins {
        DOM_ORIGINS.with(|origins| {
            origins
                .borrow_mut()
                .as_mut()
                .map(|origins| std::mem::take(&mut origins.origins))
                .unwrap_or_default()
        })
    }
}

impl Drop for DomOriginsScope {
    fn drop(&mut self) {
        DOM_ORIGINS.with(|origins| *origins.borrow_mut() = None);
    }
}

/// Suspends [`DOM_ORIGINS`] while evaluating a re-indexed sub-document so its synthetic document-0
/// cursor cannot overwrite the caller document's per-result origins (#9474).
#[must_use]
struct PauseDomOrigins(Option<DomOrigins>);

impl PauseDomOrigins {
    fn enter() -> Self {
        Self(DOM_ORIGINS.with(|origins| origins.borrow_mut().take()))
    }
}

impl Drop for PauseDomOrigins {
    fn drop(&mut self) {
        if let Some(saved) = self.0.take() {
            DOM_ORIGINS.with(|origins| *origins.borrow_mut() = Some(saved));
        }
    }
}

/// Whether the DOM route reads the origin of each result of `document` (#2427, #9474): in
/// `SeparatorsOnly` mode not for the first file's first document, whose results all compare as
/// `(0, 0)`; in `AllDocuments` mode (`--split-exp`) for every document so fresh values read
/// `filename == ""`; in `LocalOnly` mode never (each document's results are all local).
fn dom_reads_origins(document: Option<usize>) -> bool {
    DOM_ORIGINS.with(|origins| {
        origins
            .borrow()
            .as_ref()
            .is_some_and(|origins| match origins.mode {
                DomOriginsMode::SeparatorsOnly => {
                    origins.file > 0 || document.is_some_and(|d| d > 0)
                }
                DomOriginsMode::LocalOnly => false,
                DomOriginsMode::AllDocuments => true,
            })
    })
}

/// Fast pre-check before reading `cursor.document_index()` (#4871): whether `DOM_ORIGINS` is active
/// in a per-result mode and does not yet hold `results` origins (#9474).
fn dom_may_miss_origins(results: usize) -> bool {
    DOM_ORIGINS.with(|origins| {
        origins.borrow().as_ref().is_some_and(|origins| {
            origins.mode != DomOriginsMode::LocalOnly
                && (!origins.has_last || origins.last.len() != results)
        })
    })
}

/// Whether `DOM_ORIGINS` expected `results` per-result origins for `document` and does not hold a
/// matching batch yet (#9474).
fn dom_missing_origins(document: Option<usize>, results: usize) -> bool {
    DOM_ORIGINS.with(|origins| {
        origins.borrow().as_ref().is_some_and(|origins| {
            let wanted = match origins.mode {
                DomOriginsMode::SeparatorsOnly => {
                    origins.file > 0 || document.is_some_and(|d| d > 0)
                }
                DomOriginsMode::LocalOnly => false,
                DomOriginsMode::AllDocuments => true,
            };
            wanted && (!origins.has_last || origins.last.len() != results)
        })
    })
}

/// If `DOM_ORIGINS` wanted per-result origins for `cursor`'s document but a presentation-preserving
/// shortcut inside [`evaluate_yaml_cursor_in_document`] returned without recording them (or
/// recorded origins for a rewritten expression), compute them from the authoritative
/// origin-tracking evaluator while [`evaluate_yaml_cursor`]'s document scopes are still active
/// (#9474).
#[cold]
#[inline(never)]
fn ensure_dom_origins<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    local_idx: usize,
    results_len: usize,
) {
    if !dom_missing_origins(Some(local_idx), results_len) {
        return;
    }
    if jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Builtin(
                Builtin::Debug | Builtin::DebugMsg(_) | Builtin::Stderr | Builtin::System(..)
            )
        )
    }) {
        return;
    }
    let (_, origins) = generic_results_with_origins(expr, cursor);
    if origins.len() == results_len {
        set_last_dom_origins(origins);
    }
}

/// The origin of every result of each top-level comma branch of `expr` over `document`, where each
/// branch's is known from its text (#2427): a branch whose results are all nodes of the document
/// has the document's own, one whose results are all built with no document has document and
/// file 0 (`"x"` in a later file is still file 0 in yq). `None` when any branch is neither, whose
/// results' origins only the evaluation knows (`.a + 1` takes the literal's when `.a` is null).
fn dom_branch_origins(
    branches: &[&Expr],
    document: Option<usize>,
) -> Option<Vec<jq::ResultOrigin>> {
    let file = DOM_ORIGINS.with(|origins| origins.borrow().as_ref().map(|origins| origins.file))?;
    branches
        .iter()
        .map(|branch| {
            if crate::cli::yq_result_document::results_are_input_documents(branch) {
                Some(jq::ResultOrigin {
                    document: document.unwrap_or(0),
                    file,
                    detached: false,
                })
            } else if crate::cli::yq_result_document::results_have_no_document(branch) {
                Some(FRESH_RESULT)
            } else {
                None
            }
        })
        .collect()
}

/// Discards any pending origins recorded for a document that produced no results.
fn clear_last_dom_origins() {
    DOM_ORIGINS.with(|origins| {
        if let Some(origins) = origins.borrow_mut().as_mut() {
            origins.has_last = false;
            origins.last.clear();
        }
    });
}

/// Files the origins of the results a document's evaluation answered: `results` of them, or none
/// when they cannot be paired with the results (the caller then separates as before).
fn file_dom_origins(local_document: usize, results: usize) {
    DOM_ORIGINS.with(|origins| {
        if let Some(origins) = origins.borrow_mut().as_mut() {
            if origins.mode == DomOriginsMode::LocalOnly {
                origins.has_last = false;
                origins.last.clear();
                origins.origins.push_all_local(local_document, results);
                return;
            }
            let first_document = origins.mode == DomOriginsMode::SeparatorsOnly
                && origins.file == 0
                && local_document == 0;
            let has_last = origins.has_last;
            origins.has_last = false;
            if has_last && origins.last.len() == results {
                origins
                    .origins
                    .push_document(local_document, Some(&origins.last));
            } else if first_document {
                origins.origins.push_all_zero(local_document, results);
            } else {
                origins.origins.push_document(local_document, None);
            }
            origins.last.clear();
        }
    });
}

/// Records the origins of the results the DOM route converted from one evaluation, replacing any
/// an earlier evaluation of the same document recorded.
fn set_last_dom_origins(last: impl IntoIterator<Item = jq::ResultOrigin>) {
    DOM_ORIGINS.with(|origins| {
        if let Some(origins) = origins.borrow_mut().as_mut() {
            origins.last.clear();
            origins.last.extend(last);
            origins.has_last = true;
        }
    });
}

/// yq's printer rule for `---` (`printer.go` v4.53.3, #2427): a result is separated from the one
/// printed before it when its document differs from that result's, or its file from the first
/// printed result's.
#[derive(Default)]
struct PrintedOrigins {
    /// The last printed result's origin, and the first printed result's file.
    printed: Cell<Option<(jq::ResultOrigin, usize)>>,
}

impl PrintedOrigins {
    /// Whether a result of `origin` is written after a `---`, if anything was printed before it.
    fn separates(&self, origin: jq::ResultOrigin) -> bool {
        self.printed.get().is_some_and(|(last, first_file)| {
            last.document != origin.document || origin.file != first_file
        })
    }

    /// A result of `origin` was printed.
    fn printed(&self, origin: jq::ResultOrigin) {
        let first_file = self.printed.get().map_or(origin.file, |(_, file)| file);
        self.printed.set(Some((origin, first_file)));
    }
}

/// Main entry point for the yq command.
///
/// Runs [`run_yq_inner`] behind the net for the depth guards yq's own write
/// pipeline asserts (#3278): `owned_value_align_hash`,
/// `reconcile_presentation_at_depth`, `scan_anchor_soundness`,
/// `strip_presentation_style_at_depth` and `emit_yaml_value_at_depth` each
/// `assert_value_tree_depth` on the *result* of an evaluation that already
/// succeeded (`.a |= deep(400)` builds a value past `MAX_VALUE_TREE_DEPTH`
/// with no adversarial document involved), so there is no `Result` to thread
/// the signal through without re-signing the whole emission recursion. This
/// boundary reports exactly that panic -- and only that one -- as the
/// diagnostic `run_jq` already gives it, exiting with yq's own error status;
/// any other panic is re-raised unchanged.
pub fn run_yq(args: YqCommand) -> Result<i32> {
    KEPT_INPUTS.with(|kept| *kept.borrow_mut() = None);
    let (code, into_first_file) = run_yq_once(args)?;
    // #9042: nothing is written after an error, `-e` finding no match or a halt.
    let succeeded = code == exit_codes::SUCCESS && !super::stdin_offset::halted();
    let Some(plan) = into_first_file.filter(|_| succeeded) else {
        return Ok(code);
    };
    // #8520: ADR-0018 rule 4(a) — YAML that does not read back is not written. Over one file it
    // is rendered again as `--unwrapScalar=false` would; here the results are streamed, and a
    // second run cannot be trusted to produce them again (a filter or a `load` read from a pipe,
    // `now`), so the run is refused.
    if plan.check_readback {
        if let Some(err) = plan.unreadable()? {
            anyhow::bail!(
                "cannot write in-place output to {}: rendered YAML does not read back ({err}); --unwrapScalar=false writes strings as YAML",
                plan.files[0]
            );
        }
    }
    plan.commit()?;
    Ok(code)
}

/// An `-i` run over several files without `--eval-all` (#9042): yq writes every file's results into
/// the first one and leaves the others as they are. The run is the stdout one, its output collected
/// here, and [`run_yq`] writes it once the run has succeeded.
struct IntoFirstFile {
    output: std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
    files: Vec<String>,
    input_format: InputFormat,
    output_format: OutputFormat,
    front_matter: Option<FrontMatterMode>,
    document: Option<usize>,
    check_readback: bool,
    /// The files whose front-matter body the run printed.
    bodies_written: Vec<usize>,
}

impl IntoFirstFile {
    /// Each file's documents as the run read them.
    fn sources(&self) -> Result<Vec<Vec<GatheredSource>>> {
        rewind_kept_inputs();
        let format = resolve_run_input_format(self.input_format, &self.files);
        let mut sources = Vec::new();
        for file in &self.files {
            let (documents, _) = gather_input_sources(
                std::slice::from_ref(file),
                format,
                self.front_matter,
                false,
                self.output_format,
                false,
                false,
            )?;
            sources.push(documents);
        }
        Ok(sources)
    }

    /// Why the YAML to be written does not read back, if it does not.
    fn unreadable(&self) -> Result<Option<succinctly::yaml::YamlError>> {
        let mut yaml = self.output.borrow().clone();
        // A front matter's body is the input's own text, not YAML to read back.
        // Each printed body is read as the separator its closing line is. The last one ends the
        // output, so they are found from the end: a body that is only that line is otherwise any
        // separator.
        if self.front_matter.is_some() {
            let sources = self.sources()?;
            let mut end = yaml.len();
            for &file in self.bodies_written.iter().rev() {
                let Some(body) = sources[file]
                    .first()
                    .and_then(|(_, _, body, ..)| body.as_ref())
                else {
                    continue;
                };
                if let Some(at) = yaml[..end]
                    .windows(body.len())
                    .rposition(|w| w == body.as_slice())
                {
                    yaml.splice(at..at + body.len(), *b"---\n");
                    end = at;
                }
            }
        }
        if yaml.is_empty() {
            return Ok(None);
        }
        Ok(YamlIndex::build_yq(&yaml).err())
    }

    fn commit(&self) -> Result<()> {
        let sources = self.sources()?;
        // #3463: a complex mapping key would be written back as `""`.
        for (file, documents) in self.files.iter().zip(&sources) {
            for (bytes, format, _, had_bom, _) in documents {
                if *format != InputFormat::Json {
                    refuse_yaml_complex_keys_for_inplace(bytes, file, *had_bom)?;
                }
            }
        }
        // #8172: a first file holding no document `--doc` selects keeps its bytes.
        if let Some(target) = self.document {
            if eval_all_documents(&sources[0], Some(target))?.is_empty() {
                return Ok(());
            }
        }
        let mut output = self.output.borrow().clone();
        // yq writes the first file's body after the first results printed, whichever input they
        // are from. Here each body follows its own input's results, so a first file that selected
        // nothing would lose its body.
        if !self.bodies_written.contains(&0) {
            if let Some(body) = sources[0]
                .first()
                .and_then(|(_, _, body, ..)| body.as_ref())
            {
                // A later file's body that ends the output without a line break would run into
                // this one (#9308). A result that ends it, under `-o=xml` say, is left as yq
                // writes it.
                let unterminated = self
                    .bodies_written
                    .last()
                    .and_then(|&file| sources[file].first()?.2.as_ref())
                    .is_some_and(|last| {
                        !matches!(last.last(), None | Some(b'\n' | b'\r')) && output.ends_with(last)
                    });
                if unterminated {
                    output.extend_from_slice(front_matter::body_line_ending(body));
                }
                output.extend_from_slice(body);
            }
        }
        write_in_place(Path::new(&self.files[0]), &output)
    }
}

/// One run of [`run_yq`], with what `-i` over several files has left to write.
fn run_yq_once(args: YqCommand) -> Result<(i32, Option<IntoFirstFile>)> {
    // yq dies of SIGPIPE on a closed standard output or error whatever it inherited, a blocked
    // mask included (#7732, #7857).
    super::sigpipe::restore_default_on_this_thread();
    super::jq_runner::silence_depth_guard_panic_line();
    STREAM_TAIL_ERROR.with(|e| *e.borrow_mut() = None);
    UNREADABLE_FILE_ERROR.with(|e| *e.borrow_mut() = None);
    let mut into_first_file = None;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        jq::with_value_depth_on_stack_floor(|| run_yq_inner(args, &mut into_first_file))
    }));
    let code = match outcome {
        // #2839, #8907: what was good before the bad value or document is out; now the error.
        Ok(Ok(code)) if code == exit_codes::SUCCESS || code == exit_codes::YQ_FAILURE => {
            if let Some(message) = STREAM_TAIL_ERROR.with(|e| e.borrow_mut().take()) {
                eprintln!("Error: {message}");
                return Ok((exit_codes::YQ_FAILURE, None));
            }
            Ok(code)
        }
        Ok(result) => result,
        Err(payload) => {
            let Some(message) = depth_guard_panic_message(&*payload) else {
                std::panic::resume_unwind(payload);
            };
            eprintln!("Error: {message}");
            Ok(exit_codes::YQ_FAILURE)
        }
    };
    Ok((code?, into_first_file))
}

/// The escapes yq reads in `--lua-prefix` and `--lua-suffix` (#6924): `\n`, `\r`, `\t`, `\\`, `\'` and `\"`.
/// Any other backslash stays.
fn unescape_lua_option(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let read = match chars.peek() {
                Some('n') => Some('\n'),
                Some('r') => Some('\r'),
                Some('t') => Some('\t'),
                Some('\\') => Some('\\'),
                Some('\'') => Some('\''),
                Some('"') => Some('"'),
                _ => None,
            };
            if let Some(read) = read {
                chars.next();
                out.push(read);
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// yq's `--header-preprocess` (default true, #7025): whether the leading blank, comment, `%YAML`
/// and `---` lines of a YAML input are slurped as a header. A process-wide setting, as yq's own is
/// one of its decoder's preferences.
static HEADER_PREPROCESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Whether the front matter being indexed came after a byte-order mark, which the split drops:
/// set by [`apply_front_matter`], and again by [`enter_gathered_front_matter`] for a route that
/// splits every file before it indexes any.
static FRONT_MATTER_AFTER_BOM: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn run_yq_inner(mut args: YqCommand, into_first_file: &mut Option<IntoFirstFile>) -> Result<i32> {
    jq::clear_toml_decoder_comments();
    HEADER_PREPROCESS.store(args.header_preprocess, std::sync::atomic::Ordering::Relaxed);
    succinctly::jq::set_yq_header_preprocess(args.header_preprocess);
    FRONT_MATTER_AFTER_BOM.store(false, std::sync::atomic::Ordering::Relaxed);
    MARKED_FRONT_MATTERS.with(|files| files.borrow_mut().clear());
    // #7025: yq's `--string-interpolation` is a process-wide setting of its lexer.
    succinctly::jq::set_yq_string_interpolation(args.string_interpolation);
    // #7025: yq's `--yaml-fix-merge-anchor-to-spec` is a process-wide setting of its traversal.
    succinctly::yaml::set_merge_anchor_to_spec(args.yaml_fix_merge_anchor_to_spec);

    // `-j` is real yq's deprecated `--tojson` (#1731): cobra prints the warning while parsing
    // flags, so before everything else (`--version` included), and the alias is applied after
    // flag parsing, so it wins over `-o` whichever came first.
    if args.tojson {
        eprintln!("Flag --tojson has been deprecated, please use -o=json instead");
        args.output_format = OutputFormat::Json;
    }

    // #7025: `--split-exp-file` is `--split-exp` read from a file. It wins over `--split-exp`, and an
    // empty file means no split at all (`--split-exp-file empty --split-exp X` prints normally), as in
    // yq v4.53.3.
    if let Some(path) = args.split_exp_file.take() {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read split expression file: {}", path.display()))?;
        args.split_exp = (!text.is_empty()).then_some(text);
    }

    // #7040: the `eval` and `eval-all` subcommands, then #7027: what the first positional is,
    // before anything reads `filter` or `files`.
    resolve_subcommand(&mut args);
    resolve_positionals(&mut args);

    // #7025: `--security-disable-env-ops` and `--security-disable-file-ops`, for the whole run.
    let _security_scope = jq::enter_security_scope(
        args.security_disable_env_ops,
        args.security_disable_file_ops,
        args.security_enable_system_operator,
    );

    // yq's `-o` defaults to `auto` (#6703): the run's own input format, picked once from the first
    // file's extension (#4394). A `.json` file prints JSON; standard input, `.yaml`, `.yml` and any
    // other name print YAML. There is nothing to match under `-n`, `-R` or `--front-matter`, and an
    // explicit `-p` keeps the old YAML default (yq v4.53.3 says so in a deprecation warning, #5721).
    // Resolved here once, so everything below reads a concrete format; `OutputConfig::for_source`
    // still resolves it per source for a caller that builds one from an unresolved `Auto`.
    // `-p base64` / `-p uri`, or a first file named `*.base64` / `*.uri` under `-p auto` (#6925): each
    // input is decoded to one string and read as the JSON string holding it, so from here on the run
    // is a `-p json` run. `-p props` (or `*.properties`, `*.props`, `*.p`) reads each input as the
    // YAML text of its document, a `-p yaml` run. A file picked by its extension prints in the same
    // format (`-o auto`).
    // `-R` (a succinctly extension) reads raw lines whatever `-p` says, and `--front-matter` keeps
    // reading a file's front matter as YAML unless the format was asked for, as for a `*.json` file.
    let string_format = if args.raw_input
        || (args.front_matter.is_some() && args.input_format == InputFormat::Auto)
    {
        None
    } else {
        TranscodedInput::for_run(args.input_format, &get_input_files(&args))
    };
    TRANSCODED_INPUT.store(
        TranscodedInput::code(string_format),
        std::sync::atomic::Ordering::SeqCst,
    );
    if args.output_format == OutputFormat::Auto {
        let nothing_to_match = args.null_input || args.raw_input || args.front_matter.is_some();
        let json_input = args.input_format == InputFormat::Auto
            && resolve_run_input_format(InputFormat::Auto, &get_input_files(&args))
                == InputFormat::Json;
        let by_extension = args.input_format == InputFormat::Auto && !nothing_to_match;
        // `*.kyaml` and `*.ky` are read as YAML and printed as KYAML (#6925).
        let kyaml_input = by_extension
            && get_input_files(&args)
                .first()
                .and_then(|file| lowercase_extension(file))
                .is_some_and(|extension| matches!(extension.as_str(), "kyaml" | "ky"));
        args.output_format = match string_format {
            Some(TranscodedInput::Base64) if by_extension => OutputFormat::Base64,
            Some(TranscodedInput::Uri) if by_extension => OutputFormat::Uri,
            Some(TranscodedInput::Props) if by_extension => OutputFormat::Props,
            Some(TranscodedInput::Csv) if by_extension => OutputFormat::Csv,
            Some(TranscodedInput::Tsv) if by_extension => OutputFormat::Tsv,
            Some(TranscodedInput::Ini) if by_extension => OutputFormat::Ini,
            Some(TranscodedInput::Xml) if by_extension => OutputFormat::Xml,
            Some(TranscodedInput::Toml) if by_extension => OutputFormat::Toml,
            Some(_) => OutputFormat::Yaml,
            None if json_input && !nothing_to_match => OutputFormat::Json,
            None if kyaml_input => OutputFormat::Kyaml,
            None => OutputFormat::Yaml,
        };
    }
    // KYAML is YAML to the reader: every route below is the `-p yaml` one.
    if args.input_format == InputFormat::Kyaml {
        args.input_format = InputFormat::Yaml;
    }
    if let Some(format) = string_format {
        args.input_format = format.reads_as();
    }
    PROPS_ARRAY_BRACKETS.store(
        args.properties_array_brackets,
        std::sync::atomic::Ordering::SeqCst,
    );
    CSV_AUTO_PARSE.store(args.csv_auto_parse, std::sync::atomic::Ordering::SeqCst);
    TSV_AUTO_PARSE.store(args.tsv_auto_parse, std::sync::atomic::Ordering::SeqCst);
    INI_PRESERVE_QUOTES.store(
        args.ini_preserve_quotes,
        std::sync::atomic::Ordering::SeqCst,
    );
    TOML_OUTPUT.store(
        matches!(args.output_format, OutputFormat::Toml | OutputFormat::Props),
        std::sync::atomic::Ordering::SeqCst,
    );
    YAML_OUTPUT.store(
        args.output_format == OutputFormat::Yaml && !args.pretty_print,
        std::sync::atomic::Ordering::SeqCst,
    );
    *XML_INPUT_OPTIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(input_xml::XmlOptions {
        attribute_prefix: args.xml_attribute_prefix.clone(),
        content_name: args.xml_content_name.clone(),
        proc_inst_prefix: args.xml_proc_inst_prefix.clone(),
        directive_name: args.xml_directive_name.clone(),
        keep_namespace: args.xml_keep_namespace,
        raw_token: args.xml_raw_token,
        skip_directives: args.xml_skip_directives,
        skip_proc_inst: args.xml_skip_proc_inst,
        strict: args.xml_strict_mode,
    });

    // #7025: yq's `--debug-node-info` takes the printer's place, so the flags that choose how a
    // result is written (`-o`, `-I`, `-r`, `-0`, `-C`, `-P`, `-N`) have no effect.
    // `eval-all` has a printer of its own and ignores it.
    let describes_nodes = args.debug_node_info && !args.eval_all;
    // The printer takes 4 below; `tostring` keeps the run's own `-I`, as yq's does (#9029).
    let encoder_indent = usize::from(args.indent);
    node_info::set_enabled(describes_nodes, args.pretty_print);
    PRETTY_PRINT.store(
        args.pretty_print && !describes_nodes,
        std::sync::atomic::Ordering::Relaxed,
    );
    if describes_nodes {
        args.output_format = OutputFormat::Yaml;
        args.indent = 4;
        args.tab = false;
        args.unwrap_scalar = None;
        args.raw_output = false;
        args.nul_output = false;
        args.ascii_output = false;
        args.color_output = false;
        args.monochrome_output = true;
        args.sort_keys = false;
        args.pretty_print = false;
        args.yaml_compact_seq_indent = false;
        args.no_doc = true;
        // yq would write the description over the file under `-i` and name split files from it, so
        // these are refused, with the routes that read their input as something other than nodes.
        for (given, flag) in [
            (args.inplace, "--inplace"),
            (args.split_exp.is_some(), "--split-exp"),
            (args.slurp, "--slurp"),
            (args.raw_input, "--raw-input"),
        ] {
            if given {
                anyhow::bail!("--debug-node-info cannot be used with {flag}");
            }
        }
        // The other input formats are rewritten as YAML before they are read, so their nodes'
        // positions and styles are not the input's.
        if string_format.is_some() {
            anyhow::bail!("--debug-node-info reads only YAML and JSON input");
        }
    }

    // `--unwrapScalar` as yq resolves it (#7093): its own value when given, else true for YAML and
    // properties output and false for every other. `raw_output` is the "given as true" the output
    // routes read; a `false` that names the default is the default, and the one that is not (YAML,
    // where a top-level scalar then prints as a node with its style and comments) is recorded in
    // limitations.md.
    let unwrap_scalar = args.unwrap_scalar.unwrap_or(matches!(
        args.output_format,
        OutputFormat::Yaml | OutputFormat::Props
    ));
    args.raw_output = args.unwrap_scalar == Some(true);

    // #6850: `-o=props|shell|csv|tsv|base64|uri` is the run's results through that format's
    // encoder, printed raw. The program is wrapped below, once it is parsed; from here on the run
    // is a YAML-output run with `-r`.
    // yq reads the separator as a Go `char`: one byte, checked while it parses the flags (#6922).
    let csv_separator = match args.csv_separator.as_bytes() {
        [byte] => char::from(*byte),
        other => anyhow::bail!(
            "invalid argument \"{0}\" for \"--csv-separator\" flag: [{0}] is not a valid character. Must be length 1 was {1}",
            args.csv_separator,
            other.len()
        ),
    };
    CSV_SEPARATOR.store(csv_separator as u8, std::sync::atomic::Ordering::SeqCst); // #6925
                                                                                   // #6922: yq's `@props` and `@csv` operators read the same flags as `-o=props` and `-o=csv`.
    jq::set_yq_encoder_prefs(jq::YqEncoderPrefs {
        properties_separator: args.properties_separator.clone(),
        properties_array_brackets: args.properties_array_brackets,
        csv_separator,
        unwrap_scalar,
        reads_toml: string_format == Some(TranscodedInput::Toml),
        indent: encoder_indent,
        // `to_xml` indents by two whatever `-I` says, as yq's does.
        xml: XmlOptions {
            indent: 2,
            attribute_prefix: args.xml_attribute_prefix.clone(),
            content_name: args.xml_content_name.clone(),
            proc_inst_prefix: args.xml_proc_inst_prefix.clone(),
            directive_name: args.xml_directive_name.clone(),
            empty_null: string_format == Some(TranscodedInput::Xml),
        },
    });
    jq::set_yq_text_decoder(yq_text_decoder); // #6998

    let output_encoder = match args.output_format {
        OutputFormat::Props => Some(YqOutputEncoder::Props {
            separator: args.properties_separator.clone(),
            array_brackets: args.properties_array_brackets,
            unwrap: unwrap_scalar,
        }),
        OutputFormat::Shell => Some(YqOutputEncoder::Shell(
            args.shell_key_separator.clone(),
            unwrap_scalar,
        )),
        OutputFormat::Csv => Some(YqOutputEncoder::Csv(csv_separator)),
        OutputFormat::Tsv => Some(YqOutputEncoder::Tsv),
        OutputFormat::Base64 => Some(YqOutputEncoder::Base64),
        OutputFormat::Uri => Some(YqOutputEncoder::Uri),
        OutputFormat::Lua => Some(YqOutputEncoder::Lua(Box::new(LuaOptions {
            prefix: unescape_lua_option(&args.lua_prefix),
            suffix: unescape_lua_option(&args.lua_suffix),
            unquoted: args.lua_unquoted,
            globals: args.lua_globals,
        }))),
        OutputFormat::Ini => Some(YqOutputEncoder::Ini),
        // A run that read TOML has its comments on the value nodes the encoder reads: the read wrote them there
        // (#7170), so they are the value nodes' own.
        OutputFormat::Toml => Some(YqOutputEncoder::Toml(
            if string_format == Some(TranscodedInput::Toml) {
                TomlCommentSource::Toml
            } else {
                TomlCommentSource::Yaml
            },
        )),
        OutputFormat::Kyaml => Some(YqOutputEncoder::Kyaml(
            usize::from(args.indent),
            args.unwrap_scalar == Some(true),
            !args.no_doc,
        )),
        OutputFormat::Xml => Some(YqOutputEncoder::Xml(Box::new(XmlOptions {
            indent: usize::from(args.indent),
            attribute_prefix: args.xml_attribute_prefix.clone(),
            content_name: args.xml_content_name.clone(),
            proc_inst_prefix: args.xml_proc_inst_prefix.clone(),
            directive_name: args.xml_directive_name.clone(),
            empty_null: string_format == Some(TranscodedInput::Xml),
        }))),
        OutputFormat::Yaml | OutputFormat::Json | OutputFormat::Auto => None,
    };
    // #7093: YAML output with `--unwrapScalar=false` prints a scalar result as a node.
    WRAP_SCALARS.store(
        args.unwrap_scalar == Some(false)
            && output_encoder.is_none()
            && args.output_format == OutputFormat::Yaml,
        std::sync::atomic::Ordering::SeqCst,
    );
    // #8520: ADR-0018 rule 4(a) — under `-i` / `ea -i` with the default `--unwrapScalar` (not
    // given explicitly on the CLI), YAML or JSON input, and plain YAML output (not `-0`), a file
    // that emitted at least one top-level string result is checked with `YamlIndex::build_yq`
    // before writing; if it does not read back, it is re-rendered as `--unwrapScalar=false` would
    // (and refused if that still fails).
    let check_inplace_yaml_readback = args.inplace
        && args.unwrap_scalar.is_none()
        && string_format.is_none()
        && !args.raw_input
        && !args.nul_output
        && output_encoder.is_none()
        && args.output_format == OutputFormat::Yaml;
    NO_DOC.store(args.no_doc, std::sync::atomic::Ordering::SeqCst);
    // #7028: `--split-exp` names its files by the format the user asked for, which the rewrite to a
    // YAML-output run below hides for every encoder format.
    let split_exp_format = args.output_format;
    if output_encoder.is_some() {
        // Every encoder but KYAML's writes its own line ends (or none), so nothing is added after a result.
        // KYAML leaves the line end to the printer and keeps YAML's `---` between documents, which `-N`
        // removes as it does for YAML.
        // #6923: `-e` reads the value each encode saw, so start from a clean cell.
        jq::reset_output_encoder_truthy();
        let kyaml = args.output_format == OutputFormat::Kyaml;
        let kyaml_output = match (kyaml, args.unwrap_scalar) {
            (false, _) => 0,
            (true, Some(true)) => KYAML_UNWRAPPED,
            (true, _) => KYAML_QUOTED,
        };
        KYAML_OUTPUT.store(kyaml_output, std::sync::atomic::Ordering::SeqCst);
        args.no_doc = args.no_doc || !kyaml;
        args.output_encoder_joins = !kyaml;
        args.output_format = OutputFormat::Yaml;
        args.raw_output = true;
    }

    // Handle --version
    if args.version {
        println!("succinctly-yq {}", env!("CARGO_PKG_VERSION"));
        return Ok(exit_codes::SUCCESS);
    }

    // Handle --build-configuration
    if args.build_configuration {
        output::print_build_configuration("yq");
        return Ok(exit_codes::SUCCESS);
    }

    // Get the filter expression
    let filter_str = if let Some(ref path) = args.from_file {
        // yq reads the file with every CRLF turned into LF (even inside a string literal) and
        // nothing else touched: a lone CR stays and is refused as whitespace (#5616).
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read filter file: {}", path.display()))?;
        if text.contains('\r') {
            text.replace("\r\n", "\n")
        } else {
            text
        }
    } else if let Some(ref expression) = args.expression {
        // #7025: `--expression` is the filter, and an empty one is the identity, as in yq.
        if expression.is_empty() {
            ".".to_string()
        } else {
            expression.clone()
        }
    } else {
        args.filter.clone().unwrap_or_else(|| ".".to_string())
    };

    // Get input files (with --from-file, the filter positional is an input file)
    let input_files = get_input_files(&args);

    // #7027: yq refuses files beside `-n` (`yq -n . d.yaml`), where this ignored them.
    if args.null_input && !input_files.is_empty() {
        anyhow::bail!("cannot pass files in when using null-input flag");
    }

    // #2648: `filename` reads the file's name as it was given on the command
    // line; with no file argument the input is stdin, which real yq names `-`.
    // `-n` reads nothing, so it has no file to name. Held for the whole run:
    // each per-file loop below picks its own entry.
    EMPTY_DOCUMENT_RUN.with(|run| run.set(false));
    NO_WRAPPED_EMPTY_LINE.with(|cell| cell.set(false));
    let _file_names_scope = jq::enter_file_names_scope(if args.null_input {
        Vec::new()
    } else if input_files.is_empty() {
        vec!["-".to_string()]
    } else {
        input_files.clone()
    });

    // Validate flag compatibility
    if args.document.is_some() && args.raw_input {
        anyhow::bail!("--doc and --raw-input are incompatible");
    }

    if args.front_matter.is_some() {
        if args.document.is_some() {
            anyhow::bail!("--front-matter and --doc are incompatible");
        }
        if args.null_input {
            anyhow::bail!("--front-matter and --null-input are incompatible");
        }
        if args.raw_input {
            anyhow::bail!("--front-matter and --raw-input are incompatible");
        }
        if args.input_format == InputFormat::Json || string_format.is_some() {
            // Front matter is YAML by definition (the `---`-fenced header),
            // so `apply_front_matter` always forces `InputFormat::Yaml` once
            // a mode is set -- reject an explicit, contradictory
            // `--input-format json` instead of silently overriding it. A
            // transcoded format is read as JSON or YAML by now and is named as given (#6925).
            let given = string_format.map_or("json", TranscodedInput::name);
            anyhow::bail!("--front-matter and --input-format {given} are incompatible");
        }
        if args.front_matter == Some(FrontMatterMode::Extract) && args.inplace {
            // `extract` never captures a body to reattach (only `process`
            // does, see `apply_front_matter`), so `--inplace` would
            // overwrite the file with just the transformed front matter,
            // silently discarding everything after the closing fence.
            anyhow::bail!(
                "--front-matter=extract and --inplace are incompatible (would discard the file's body); use --front-matter=process instead"
            );
        }
        if args.front_matter == Some(FrontMatterMode::Process) {
            if args.slurp {
                anyhow::bail!("--front-matter=process and --slurp are incompatible");
            }
            // Only explicit `Json` is rejected now (#1493): front-matter
            // content is always forced to `InputFormat::Yaml`
            // (`apply_front_matter`), so `Auto` always resolves to `Yaml`
            // here too (`Self::for_source`) -- accepting it is no longer
            // the "silently slips through and wraps a JSON body in `---`
            // fences" bug this guard was written to close, since `Auto`
            // can no longer resolve to anything but `Yaml` in this
            // specific context.
            if args.output_format == OutputFormat::Json {
                anyhow::bail!(
                    "--front-matter=process requires YAML output (got -o/--output-format json)"
                );
            }
        }
    }

    if args.split_exp.is_some() {
        if args.slurp {
            anyhow::bail!("--split-exp and --slurp are incompatible");
        }
        if args.inplace {
            anyhow::bail!("--split-exp and --inplace are incompatible");
        }
        if args.raw_input {
            anyhow::bail!("--split-exp with --raw-input is not yet supported");
        }
        if args.front_matter.is_some() {
            anyhow::bail!("--split-exp and --front-matter are incompatible");
        }
    }

    if args.eval_all && args.inplace {
        // #7042: yq reads `-` as stdin, which has no file to write back to; refused before anything
        // is read, as the other `-i` routes do (#4367).
        if get_input_files(&args)
            .iter()
            .any(|file| is_stdin_file_argument(Path::new(file)))
        {
            anyhow::bail!(
                "write in place flag only applicable when giving an expression and at least one file"
            );
        }
    }
    if args.eval_all {
        if args.slurp {
            anyhow::bail!(
                "--eval-all and --slurp are incompatible: both combine inputs into a single evaluation"
            );
        }
        if args.raw_input {
            anyhow::bail!("--eval-all and --raw-input are incompatible");
        }
        if args.front_matter.is_some() {
            anyhow::bail!("--eval-all and --front-matter are incompatible");
        }
    }

    // #7052: `-n` evaluates against yq's empty node, which is what an input holding no document
    // reads as; the run is the one `printf '' | yq` is, whose empty document prints, serializes and
    // compares as yq's does (`yq -n .` is a blank line, `[.]` is `-`).
    NULL_INPUT_IS_EMPTY_STDIN.store(args.null_input, std::sync::atomic::Ordering::SeqCst);
    if args.null_input {
        args.null_input = false;
        args.raw_input = false;
        // yq's `-n` reads nothing, so `-p` has no input to read as (`yq -n -p=csv .` is a blank line).
        args.input_format = InputFormat::Yaml;
        TRANSCODED_INPUT.store(
            TranscodedInput::code(None),
            std::sync::atomic::Ordering::SeqCst,
        );
    }

    JQ_EXTENSION_KEYS.store(args.jq_extensions, std::sync::atomic::Ordering::Relaxed);
    // Parse the jq program (use Yq mode for extended identifier syntax like kebab-case)
    let mut program = jq::parse_program_with_mode_and_extensions(
        &filter_str,
        jq::ParserMode::Yq,
        args.jq_extensions,
    )
    .map_err(|e| anyhow::anyhow!("parse error: {e}"))?;
    // #9406: that layout holds a value's comment at its key, where a write to the value's own
    // (`.. head_comment = ""`) does not reach it. Comment reads consult the TOML decoder's
    // comment tree directly (#9494), so only comment writes take the layout off.
    let writes_a_comment = split_exp_format == OutputFormat::Props
        && jq::walk::any_subexpr(&program.expr, &mut |e| {
            matches!(
                e,
                Expr::MetaAssign {
                    slot: jq::MetaSlot::HeadComment
                        | jq::MetaSlot::LineComment
                        | jq::MetaSlot::FootComment
                        | jq::MetaSlot::Comments,
                    ..
                }
            )
        });
    if writes_a_comment {
        TOML_OUTPUT.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    // #8125: yq's `~` and container keys are nodes a string key only prints like, so they are
    // read as keys only in a filter that reads and builds, where nothing but the printer sees
    // them. `--split-exp` reads each result.
    let keys_print_as_yq = args.split_exp.is_none()
        && jq::walk::yq_only_reads_and_builds(&program.expr)
        && jq::walk::yq_computed_keys_reach_output(&program.expr);
    // A container key prints as `""` in JSON only: yq's YAML holds the container itself. Not
    // under `ea`, which binds over all documents at once in yq, nor under `-i`. And only over
    // YAML or JSON, by `-p` or by every file's extension: another decoder's collections can
    // carry the text `null` as yq's keys.
    let reads_yaml_or_json = string_format.is_none()
        && (args.input_format != InputFormat::Auto
            || get_input_files(&args).iter().all(|file| {
                TranscodedInput::for_run(InputFormat::Auto, std::slice::from_ref(file)).is_none()
            }));
    jq::set_yq_container_keys(
        keys_print_as_yq
            && args.output_format == OutputFormat::Json
            && !args.eval_all
            && !args.inplace
            && reads_yaml_or_json
            && jq::walk::yq_container_keys_print_empty(&program.expr),
    );
    // Parsed once already, so this second reading of the same text cannot fail. A key spelled
    // `Null` or `NULL` (#8182) is read the same way as one spelled `~`.
    let spells_a_null = filter_str.contains('~')
        || filter_str
            .as_bytes()
            .windows(4)
            .any(|word| word != b"null" && word.eq_ignore_ascii_case(b"null"));
    if keys_print_as_yq && spells_a_null {
        if let Ok(spelled) =
            jq::parse_program_spelling_yq_tilde_keys(&filter_str, args.jq_extensions)
        {
            program = spelled;
        }
    }

    // #8162: whether an empty XML input is a document in this run, decided before any is read.
    let xml_null_is_document = string_format == Some(TranscodedInput::Xml)
        && reads_xml_null_document(&args, &program.expr);
    XML_NULL_IS_DOCUMENT.store(xml_null_is_document, std::sync::atomic::Ordering::SeqCst);
    // Every document of such a run's `--eval-all` list is one yq reads, a `null` one included.
    let _documents_read = xml_null_is_document.then(jq::enter_every_document_read_scope);

    // Parse variables
    let context = parse_variables(&args)?;

    // Substitute named variables (--arg/--argjson) and the $ARGS special
    // variable into the expression AST before evaluating, mirroring the jq
    // runner (see jq_runner.rs). Without this, filter references like `$g`
    // error as "undefined variable" even though the values were parsed (#284).
    //
    // #7616: yq has no `$ARGS` (`yq -n '[$ARGS] | length'` is `0`, as for any unbound name), so it
    // is bound only under `--jq-extensions`; without the flag it is an ordinary variable name, like
    // `$ENV` (`dollar_var_expr` in `parser.rs`).
    let args_value = build_args_var(&context);
    let mut all_vars: Vec<(&str, &OwnedValue)> =
        context.named.iter().map(|(k, v)| (k.as_str(), v)).collect();
    if args.jq_extensions {
        all_vars.push(("ARGS", &args_value));
    }
    // #9086: asked before a variable is spliced in below, for the whole run.
    let _setpath_uncounted = jq::enter_yq_setpath_uncounted_scope(&program.expr);
    program.expr = jq::substitute_vars_yq(&program.expr, all_vars.iter().copied());

    // #1473: same compile-time function resolution the jq runner does, before
    // any document is read.
    //
    // Real yq has no `def` at all — its lexer rejects `def f: 42; f` outright
    // (`invalid input text`, verified against v4.53.3) — so succinctly's `def`
    // support is an extension here and ADR-0018's reference-fidelity rule sets
    // no expectation to match. Rejecting an unresolvable call up front is the
    // directionally yq-ish answer anyway, since yq rejects an unknown
    // identifier at lex time; the wording and exit code stay yq's own uniform
    // `Error: …` / 1, not jq's compile-error shape.
    //
    // No `ModuleLoader` here (yq has no module system), so unlike the jq
    // runner there is nothing that must run first; the only ordering
    // constraint is that `--jq-extensions` gating already happened, which it
    // did — a gated jq-only builtin is a *parse* error above, never a residual
    // `FuncCall` reaching this pass.
    //
    // Deliberately still the singular `resolve_func_calls` (first error only),
    // not `resolve_func_calls_all` (#2037): that split exists to match jq's
    // own `jq: N compile errors` count and per-call line numbers, and yq's
    // uniform `Error: …` wording has no count or per-call position to match
    // in the first place — real yq has no `def` at all (see above), so there
    // is no reference behaviour for "more than one unresolved call" to be
    // unfaithful to here. Reporting only the first is simply what this
    // extension has always done, not a shortcut #2037 introduced or one that
    // needs revisiting alongside it.
    if let Err(unresolved) = jq::resolve_func_calls_yq(&mut program.expr) {
        anyhow::bail!("{unresolved}");
    }
    // #9128: a pipe nested as an operand answers yq's empty-stage rule, outside a write too; asked of
    // the program as written, as the scope above is. Not under `--eval-all`, which hands the program
    // a list of nodes where a pipe of the scope's own runs once per node (`1 | .zz | (5 + 1)` over
    // two documents printed `6` twice, as yq prints it once), nor under `--split-exp`, whose name
    // expression runs with the scope open and is not the program checked.
    let _run_reemit = (!args.eval_all && args.split_exp.is_none() && args.split_exp_file.is_none())
        .then(|| jq::enter_yq_run_reemit_scope(&program.expr));
    // #8174: decided on the program as written, before the `-o` encoder is piped on.
    let _alias_refusal = jq::enter_alias_refusal_scope(Some(&program.expr));
    // #7154, #7180: decide once per run whether per-node yq origin tracking is observable.
    let _origin_tracking = jq::enter_yq_origin_tracking_scope(
        &program.expr,
        args.split_exp.is_some() || args.debug_node_info,
    );
    // #8181: `-e` reads a printed node by yq's rule when the program only navigates, decided before
    // the `-o` encoder is piped on. Under `-i`, not for an output other than YAML (whose text of `False` or `!foo false` is not yq's): there the
    // rule's extra matches would write files yq leaves, or text yq does not write.
    // Only `-e` reads it: a run without one pays nothing per result.
    if args.exit_status {
        jq::set_yq_node_match_rule(
            is_pure_navigation(&program.expr)
                && !(args.inplace
                    && (args.output_format != OutputFormat::Yaml || output_encoder.is_some())),
            args.inplace,
        );
        // #8219: `--eval-all` reads its documents through a rebuilt tree that keeps no alias and no
        // custom tag, so a slice there cannot tell a `!!null` node from an alias to one.
        jq::set_yq_slice_reads_node_tags(!args.eval_all);
    }
    // #9042: `-i` over several files is yq's plain run with its output written to the first file.
    // From here on it runs as the stdout run it is; [`run_yq`] writes the file. `--eval-all`
    // collects its own (#7042).
    if args.inplace && !args.eval_all && input_files.len() > 1 {
        // #4367: yq reads `-` as stdin, which has no file to write back to.
        if is_stdin_file_argument(Path::new(&input_files[0])) {
            anyhow::bail!(
                "write in place flag only applicable when giving an expression and at least one file"
            );
        }
        args.inplace = false;
        KEPT_INPUTS.with(|kept| {
            kept.borrow_mut().get_or_insert_with(Vec::new);
        });
        *into_first_file = Some(IntoFirstFile {
            output: std::rc::Rc::default(),
            files: input_files.clone(),
            input_format: args.input_format,
            output_format: args.output_format,
            front_matter: args.front_matter,
            document: args.document,
            check_readback: check_inplace_yaml_readback,
            bodies_written: Vec::new(),
        });
    }
    // #7019: read before the #5450 fold below, which moves a navigation inside an array, and before
    // the `-o` encoder is piped on.
    let results_have_no_document =
        crate::cli::yq_result_document::results_have_no_document(&program.expr);
    // #2427: yq separates every result of a file after the first printed result's when each is a
    // node of its own document; a run over several files only (`-i` writes each file on its own).
    // Under `--eval-all` only a run rerouted to the per-document route does (#9066), which is
    // known once the documents are read: both flags below are settled there.
    let input_document_results =
        crate::cli::yq_result_document::results_are_input_documents(&program.expr);
    let files_share_output = !args.inplace && input_files.len() > 1 && input_document_results;
    // ADR-0030 P3b (#2427): a filter that is neither has its results' documents and files read one
    // by one as the evaluator hands them over (`results_with_origins`), for every document but the
    // first file's first, whose results are all of document 0 and file 0.
    // Not under `--doc`, succinctly's own flag, whose document prints as if it were the only one.
    let results_need_origins = !args.inplace
        && !args.null_input
        && args.document.is_none()
        && matches!(args.output_format, OutputFormat::Yaml | OutputFormat::Auto)
        && !results_have_no_document
        && !input_document_results
        && !contains_split_doc(&program.expr);
    let printed_origins = PrintedOrigins::default();
    // The same for `--eval-all`, whose one evaluation hands its results over with their origins.
    // Its results interleave the documents (`.x, .x` is each document's `.x`, then each again), so
    // results that are all nodes of the input documents are read one by one too.
    let eval_all_origins = args.eval_all
        && !args.inplace
        && !args.null_input
        && args.document.is_none()
        && (args.split_exp.is_some()
            || matches!(args.output_format, OutputFormat::Yaml | OutputFormat::Auto))
        && !results_have_no_document
        && !contains_split_doc(&program.expr);
    let mut eval_all_result_origins: Option<Vec<jq::ResultOrigin>> = None;
    let m2_file_index = Cell::new(0usize);
    // #5450: `.a | [.[] | key]` is `[.a[] | key]`, whose key nodes keep their presentation. Not under
    // `--eval-all`, where an array collects every document's results into one (#4380).
    if !args.eval_all {
        // #5429: `X | .` is `X`, and taking it as `X` takes `X`'s route: `[.[]] | .` streams its
        // nodes with their presentation as `[.[]]` does, instead of building each one's tree. Only
        // for YAML output, the one that prints presentation: JSON is printed faster from the
        // built value.
        if matches!(args.output_format, OutputFormat::Yaml | OutputFormat::Auto) {
            if let Some(stripped) = without_identity_tail(&program.expr) {
                program.expr = stripped;
            }
        }
        if let Some(folded) = fold_nav_into_key_array(&program.expr) {
            program.expr = folded;
        }
    }

    // #7036: `--split-exp` encodes each result after naming it, in `write_split_result`.
    let mut split_encoder: Option<YqOutputEncoder> = None;
    // #9259: the `-o` encoders whose route under `--eval-all` follows the filter as written, so that
    // it keeps comments. `xml` and `toml` write comments too but keep the list route: the document
    // route prints a marker line's comment for them where yq prints none.
    let encoder_piped = args.split_exp.is_none()
        && matches!(
            output_encoder,
            Some(
                YqOutputEncoder::Kyaml(..)
                    | YqOutputEncoder::Props { .. }
                    | YqOutputEncoder::Lua(_)
            )
        );
    if let Some(format) = output_encoder {
        if args.split_exp.is_some() {
            split_encoder = Some(format);
        } else {
            let encode = Expr::Format(FormatType::YqOutput(format));
            program.expr = Expr::Pipe(vec![program.expr, encode].into());
        }
    }
    let split_for_enc = split_encoder
        .as_ref()
        .is_some_and(|e| jq::yq_encoder_writes_comments(e) || jq::yq_encoder_reads_spelling(e));

    // #8059: named on the program as it is evaluated, which nothing changes from here on. A
    // `-o` encoder piped on above runs after the program's last stage, and so does a
    // `--split-exp`, which reads each result.
    let _tail_write = args
        .split_exp
        .is_none()
        .then(|| jq::enter_yq_tail_write_scope(&program.expr));

    // #7977 step 10: a program with a recursive `def` (a `--jq-extensions` program) runs on the
    // call machine, compiled in yq mode, when it takes it and the run writes nothing of a YAML
    // document but its values: JSON output of YAML or JSON input, one document at a time, not
    // written back. The machine's values are owned, and keep no comment, anchor, alias, tag or
    // style, which the shipped route writes back where its result is a node of the document, so
    // a YAML output would differ; it never runs there. Pinned on the program as it is evaluated,
    // which nothing changes from here on.
    let _call_machine_pin = (args.output_format == OutputFormat::Json
        && !args.inplace
        && !args.eval_all
        && args.split_exp.is_none()
        && args.front_matter.is_none()
        && reads_yaml_or_json)
        .then(|| {
            crate::cli::jq_runner::call_machine::configure_yq();
            jq::path_mode::pin_yq_route(&program.expr)
        });

    // Parse the --split-exp expression, if given, once up front, applying
    // the same --arg/--argjson/$ARGS substitution as the main filter --
    // otherwise a filename expression referencing `--arg`-provided values
    // (e.g. an output directory prefix) fails as an undefined variable even
    // though the same flag works for the main filter. `$index` is bound
    // separately, per output result (see `write_split_result`).
    let split_expr: Option<Expr> = args
        .split_exp
        .as_deref()
        .map(|s| {
            let mut expr = jq::parse_program_with_mode_and_extensions(
                s,
                jq::ParserMode::Yq,
                args.jq_extensions,
            )
            .map(|p| jq::substitute_vars_yq(&p.expr, all_vars.iter().copied()))
            .map_err(|e| anyhow::anyhow!("parse error in --split-exp expression: {e}"))?;
            // #1473: the filename expression is a second, independently parsed
            // program, so it needs its own resolution pass -- the main
            // filter's says nothing about it.
            if let Err(unresolved) = jq::resolve_func_calls_yq(&mut expr) {
                anyhow::bail!("{unresolved} in --split-exp expression");
            }
            Ok(expr)
        })
        .transpose()?;

    // Output configuration
    let mut output_config = OutputConfig::from_args(&args);
    // #7019: yq writes `---` only between results whose document index differs, and a result built
    // from a document's root or from nothing has index 0, as every other one of its kind does.
    // `-i` keeps the separators: without them a file of several documents is rewritten as one
    // (`length` over three becomes `3 3 3`, one string, when read back), which loses the documents
    // (ADR-0018: matching would corrupt the file; recorded in limitations.md).
    output_config.no_doc |= results_have_no_document && !args.inplace && into_first_file.is_none();
    // `-i` never writes ANSI to a file (#809), `--eval-all` included (#7042).
    if args.inplace || into_first_file.is_some() {
        output_config.use_color = false;
    }

    // Set up output
    let stdout = std::io::stdout();
    // `--eval-all --inplace` collects the results to write them to the first file (#7042), as
    // `-i` over several files does (#9042).
    let mut writer = LoudFlushWriter::new(match into_first_file {
        Some(plan) => OutSink::Shared(plan.output.clone()),
        None if args.eval_all && args.inplace => OutSink::Buffer(Vec::new()),
        None => OutSink::Stdout(stdout.lock()),
    });

    // yq --exit-status semantics: exit 1 unless some result is truthy.
    // Unlike jq (which inspects only the last output value), yq treats empty
    // output and all-falsy output alike as "no matches found".
    let mut any_truthy = false;

    // #1564: set by the default path / --split-exp when
    // `gather_input_sources` finds a later file that fails `--validate` --
    // rather than bailing immediately (losing the earlier files' already-
    // valid output, the bug this exists to fix), those two branches still
    // process/emit whatever passed and defer reporting the failure's exit
    // code until the shared tail below, after that output is written.
    let mut deferred_validate_exit_code: Option<i32> = None;

    // Uncaught evaluation errors. Evaluation continues past one, so the failure
    // is remembered here and turned into yq's exit 1 below (#355).
    let mut sink = ErrorSink::default();
    if args.on_error == Some(OnError::Continue) {
        sink.continue_past_program_errors();
    }
    // #1615: set when a streamed *identity* render was cut off part-way
    // through a document by a decode failure. Only the identity/P9 branches
    // can leave the output mid-document: they stream a container's structure
    // directly, so `a: 1\nb: ` is already written by the time the bad scalar
    // is reached, with no newline to close it. The *evaluated* branches
    // cannot -- `GenericResult`'s streamers report through `StreamStats`
    // without emitting a partial scalar, which is why an evaluated filter
    // still continues to the next document (#355) and only this flag stops
    // the loop. Declared here, before `stream_cursor!`, because a bare
    // identifier inside a `macro_rules!` resolves against definition-site
    // scope -- the same reason `sink` itself lives out here.
    // A `Cell`, not a plain `bool`: `stream_cursor!` expands in several
    // places where nothing downstream reads the flag (the `--inplace`
    // single-document arm has no loop to break out of), and a plain
    // assignment there is a dead store -- `unused_assignments` fires, which
    // `-D warnings` turns into a CI failure. `Cell::set` is a method call, so
    // the lint does not apply, and the flag stays one shared value.
    let stream_truncated = core::cell::Cell::new(false);
    // #8520: tracks whether the current `--inplace` M2-fast-path file emitted at least one
    // top-level string result so non-string edits skip `YamlIndex::build_yq` completely. Uses
    // `Cell` for the same reason as `stream_truncated` above.
    let stream_emitted_string = core::cell::Cell::new(false);

    // Check if expression contains split_doc - if so, each result is a separate document
    let has_split_doc = contains_split_doc(&program.expr);

    // #4380: `--eval-all` evaluates through the owned-value route, which
    // carries no `CommentTree`, so it drops every comment, anchor and style
    // even for `.`. For a filter real yq answers the same either way
    // (`eval_all_matches_per_document`) the run is rerouted through the plain
    // per-document route, which keeps all three -- once the owned-value route has
    // shown it would have succeeded. That evaluation is the contract being kept:
    // the bridge's nesting-depth, colliding-key and stray-comma refusals, a source
    // failing `--validate` ending the run before any output (#1564), and an
    // erroring document printing nothing at all, where the plain route would
    // print the documents before it. A run it fails hands its results and its
    // gathered sources on to the `--eval-all` branch below unchanged.
    //
    // Left on that branch regardless: JSON-sourced input (no comment or anchor to
    // keep, and the plain route spells `1e19` where `--eval-all` gives `1e+19`,
    // #2902).
    // `--eval-all` evaluates through the owned-value route, which runs no metadata pass: a
    // `tag =` there would be dropped without a word (#2796).
    if args.eval_all && writes_tag(&program.expr) {
        anyhow::bail!("tag = ... is not supported with --eval-all (#2796)");
    }
    let _tostring_style_run =
        (args.eval_all || args.slurp || args.raw_input).then(jq::tostring_style::enter);
    let mut eval_all_pregathered: Option<(Vec<GatheredSource>, Option<i32>)> = None;
    let mut eval_all_results: Option<Vec<OwnedValue>> = None;
    // #8506: how many documents the list route read, so its printer knows whether a `---` can mark a
    // change of document.
    let mut eval_all_document_count: Option<usize> = None;
    let mut eval_all_per_document = false;
    // ADR-0030 P2 (#5429): the presentation gate of the `--eval-all` evaluation, open from the
    // evaluation to the output of its results.
    let mut ea_presented: Option<ea_presentation::EaPresentation> = None;
    // The filter as written: an `-o` encoder piped on above is yq's printer, which takes no part
    // in how the filter runs over the documents (#9259). Not under `-i`, which stays on the list
    // route: that changes what is written over the input files, and is left to #4380.
    let filter_expr = match &program.expr {
        Expr::Pipe(stages) if encoder_piped && !args.inplace => &stages[0],
        expr => expr,
    };
    // #8234: a lone write whose right side is no literal answers each document on its own where
    // yq reads that right side in none of them (the documents are checked once read, below).
    let per_document_by_shape = eval_all_matches_per_document(filter_expr)
        || eval_all_metadata_write_per_document(filter_expr);
    // #8132: a lone key rename to a string answers each document on its own too, where the list
    // is not empty (checked once read, below).
    let key_rename = eval_all_key_rename_per_document(filter_expr);
    // #8054: or a `del()` of its own that selects by node metadata, which the owned value
    // answers with defaults and the per-document route resolves on each document's cursor.
    let by_shape = resolve_run_input_format(args.input_format, &input_files) == InputFormat::Yaml
        && (per_document_by_shape || key_rename || is_lone_write(filter_expr));
    // `-i` writes the one evaluation's results to the first file (#7042). With one file that is the
    // file the per-document route writes back, so a filter of a per-document shape takes the
    // rewrite too (#8748); with several files, or another filter, it never does. Every run without
    // `-i` is read here, whatever its filter, because a list that holds one null document takes
    // the plain route too (#5721, below); a run that does not hands its sources and its results on
    // to the `--eval-all` branch, which evaluates them the same way.
    let one_file_rewrite = input_files.len() == 1 && by_shape && per_document_by_shape;
    // The reports before any evaluation: `-i` keeps the file when one is added (#8748).
    let reports_before_eval_all = sink.report_count();
    if args.eval_all && (!args.inplace || one_file_rewrite) && !args.null_input {
        let gathered = gather_input_sources(
            &input_files,
            args.input_format,
            args.front_matter,
            args.validate,
            args.output_format,
            args.eval_all,
            false,
        )?;
        if gathered.1.is_none() {
            // ADR-0030 P2 (#5429): the sources whose presentation the results may name keep the
            // index they are read through.
            let split_keep_all = split_expr.as_ref().is_some_and(split_reads_context);
            let presented_sources = ea_presentation::presented_sources(
                eval_all_presents(&args, &input_files) || split_for_enc,
                split_keep_all,
                &gathered.0,
            );
            let (all_docs, presented_indexes, alias_tables) =
                eval_all_documents_keeping(&gathered.0, args.document, &presented_sources, true)?;
            eval_all_document_count = Some(all_docs.len());
            // #8234: every document skips the right side, so none reads the list. A source with an
            // anchor or an alias keeps the list route: the write there follows the alias table,
            // which this check does not install (a byte scan, as `eval_all_documents_with_trees`).
            let source_has = |mark: u8| gathered.0.iter().any(|(bytes, ..)| bytes.contains(&mark));
            // #8132: a key rename keeps the list route over a source with an alias: renaming a key
            // inside an anchored node leaves the alias's copy with the old key on the document
            // route, where yq's alias follows the anchor.
            // #8497: a multi-document write with a computed index key reads its key across the
            // whole document list, so it stays on the list route rather than rerouting per doc.
            let multi_doc_computed_key = all_docs.len() > 1
                && jq::walk::any_subexpr(&program.expr, &mut |e| {
                    matches!(e, Expr::IndexExpr { .. })
                });
            let per_document_by_list = by_shape
                && (per_document_by_shape
                    || (key_rename && !all_docs.is_empty() && !source_has(b'*'))
                    || (!all_docs.is_empty()
                        && !multi_doc_computed_key
                        && !source_has(b'&')
                        && !source_has(b'*')
                        && all_docs
                            .iter()
                            .all(|(doc, ..)| jq::yq_unread_rhs_write(filter_expr, doc).is_some())));
            // #5721: yq evaluates a list of one document as it evaluates that document alone, so
            // the plain route's answer is `ea`'s whatever the filter. It is taken for a null
            // document, which is how the owned value reads an empty input (an empty stdin or
            // `-n`, an empty or comment-only file, a lone `---`, empty JSON or XML): only the plain
            // route spells it as yq does, as nothing (`[.]` is `-`, `select(true)` a blank line,
            // and a comment-only file prints its comments), where the owned value can only print
            // `null`. The list is not evaluated first, as it is for the shapes above: the filter
            // would run twice, and a `system` or `debug` in it act twice, for an answer the plain
            // route gives in any case, an error included.
            if matches!(
                all_docs.as_slice(),
                [(
                    OwnedValue::Null
                        | OwnedValue::SpelledScalar(succinctly::jq::ScalarKind::Null, _),
                    ..
                )]
            ) || (all_docs.len() == 1
                && !args.inplace
                && split_expr.is_none()
                && eval_all_presents(&args, &input_files)
                && gathered.0.len() == 1
                && gathered.0[0].1 == InputFormat::Yaml
                && reshape_presentation::is_key_listing_query(&program.expr))
            {
                eval_all_per_document = true;
            } else {
                let reported = sink.report_count();
                let _positions = source_positions::enter(&program.expr, &gathered.0);
                let _names = eval_all_names_scope();
                let _shared_nodes = eval_all_shared_nodes_scope(&program.expr, &gathered.0);
                let _unshared =
                    unshared_document_scope(&program.expr, || sources_share_no_node(&gathered.0));
                ea_presented = ea_presentation::enter(
                    &gathered.0,
                    presented_indexes,
                    &all_docs,
                    split_keep_all,
                );
                let (query_result, origins) = eval_documents_together_noting_origins(
                    &program.expr,
                    &all_docs,
                    eval_all_origins,
                    ea_presented.as_mut(),
                    alias_tables,
                );
                let results = query_result_to_owned_values(query_result, &mut sink);
                eval_all_result_origins = origins;
                if per_document_by_list
                    && sink.report_count() == reported
                    && sink.halted().is_none()
                {
                    eval_all_per_document = true;
                    ea_presented = None;
                } else {
                    eval_all_results = Some(results);
                }
            }
        }
        eval_all_pregathered = Some(gathered);
    }
    let per_document_output = !args.eval_all || eval_all_per_document;
    let results_are_input_documents = per_document_output && files_share_output;
    let per_result_origin = per_document_output && results_need_origins;

    // M2/M2.5 streaming fast path: navigation queries stream results
    // directly from the document cursor, skipping the OwnedValue DOM (and
    // its IndexMap, which cannot represent duplicate mapping keys — #442).
    // Compact output always qualified; indented (pretty) output now does
    // too, since both the YAML- and JSON-target streamers are indent-aware.
    // This avoids building OwnedValue DOM for:
    // - Identity: `.`
    // - Field access: `.field`
    // - Index access: `.[0]`
    // - Iteration: `.[]`
    // - Chained navigation: `.field[0].name`
    //
    // Supports both JSON and YAML output formats.
    let is_identity = matches!(program.expr, Expr::Identity);
    // #978: `args.input_format` is the *raw*, unresolved CLI flag - it's
    // `Auto` whenever the user relies on `.json`-extension detection
    // instead of typing `--input-format json` explicitly, which
    // `resolve_input_format` (used everywhere else JSON input is handled)
    // still correctly resolves to `Json`. `mark_json_sourced_indices`
    // below needs that same resolution, not the raw flag, or a bare
    // `succinctly yq '.' file.json` (arguably the more common way to hit
    // this than the explicit flag) would still leak the #978 bug back in.
    //
    // #978 originally disabled M2 streaming outright for JSON input here
    // (`is_m2_streamable` used to `&& !any_input_is_json`), trading away
    // M2's performance *and* its incidental duplicate-key preservation
    // (#996) to fix a real bug: neither M2 streamer discarded a JSON
    // number's own decimal-point/exponent spelling the way the DOM path's
    // `to_owned_canonicalizing_numbers` does (`1.50` stayed `1.50`, `1e2` became
    // `100.0` instead of real yq's `100`). #996 fixed that at the source
    // instead — `YamlIndex::mark_json_sourced` (set below, right after
    // each M2-path `YamlIndex::build` call) makes `src/yaml/light.rs`'s
    // streaming formatters canonicalize a `Float` the same way the DOM
    // path already does, so M2 no longer needs to be disabled for JSON
    // input at all: it now gets *both* correct numbers and duplicate-key
    // preservation, matching real yq on both counts.
    // #9447: a write inside `select(..)` changes the document that the streamed cursors cannot show.
    let writes_inside = jq::yq_writes_inside::<YqSemantics>(&program.expr);
    let is_m2_streamable = !writes_inside && can_use_m2_streaming_yq(&program.expr);
    // #3475: an array of the document's own nodes (`[.users[] | select(.age > 30)]`) streams from
    // their cursors too, to stdout: the DOM route copied the whole sequence into an owned value
    // and a comment tree first. `--inplace` and `--slurp` keep their own gates. `--sort-keys`
    // keeps the DOM route for every document: the two routes have not been compared under it
    // since the DOM route began sorting flow mappings (#9145).
    let streams_array_of_nodes = !args.sort_keys && is_array_of_nodes(&program.expr);
    // #8444: a slice alone (`.a[1:]`) streams as the sequence of the element nodes it covers, to
    // stdout, under the same conditions: the DOM route copied the slice and replayed its
    // elements' presentation. Each node is checked before the first byte, as for an array of
    // nodes, so the flag that asks for that check covers both.
    let streams_slice_of_nodes = !args.sort_keys && is_slice_of_nodes(&program.expr);
    let streams_nodes = !writes_inside && (streams_array_of_nodes || streams_slice_of_nodes);
    // #5283: a query that is itself a `,` of M2-streamable branches streams too. The evaluator
    // already answers one as the nodes its branches name (`eval_comma_generic`, #1361), and the
    // DOM route they used to take rebuilt each as an `IndexMap`, collapsing a duplicate mapping
    // key that yq prints (`., .b` on `a: 1 / a: 2`) and raising on a colliding undecodable key
    // that `.` echoes (#2645). Stdout only: the in-place and slurp gates keep theirs. `-C` (#808,
    // `ColorSink::Colored`) and `-0` (`NulCheckedSink`, one result at a time) stream like any other
    // query, so neither flag sends a comma back to the DOM route (#5414).
    let comma_branches = top_level_comma_branches(&program.expr).filter(|branches| {
        !writes_inside
            && branches
                .iter()
                .all(|branch| can_use_m2_streaming_yq(branch))
    });
    let is_m2_streamable_comma = comma_branches.is_some();
    // What each `stream_cursor!` evaluates and streams, in order: the branches of a streamed
    // comma, each as a query of its own (a node keeps what its cursor carries), else the query.
    let stream_branches: Vec<&Expr> = comma_branches.unwrap_or_else(|| vec![&program.expr]);
    let reorders_root_sequence = reorders_a_sequence(&program.expr);
    // #7099: `map`, `map_values` and `omit` over a scalar or null document stream the node itself,
    // which has no header of its own to keep.
    let scalar_document_head = reshape_presentation::carries_scalar_document_leading(&program.expr);
    // #6986: the navigation in front of a `NAV | map(f)`, whose result prints in flow when the node
    // it maps is a flow-style one.
    let map_read_nav = split_map_read(&program.expr).map(|(nav, _)| nav);
    // #2276 code review (found live against this exact binary, on top of
    // #2262): `any_input_is_json` -- the same run-wide boolean #978
    // introduced and #996 later removed from `is_m2_streamable` above --
    // is reintroduced here, narrower this time: it gates only
    // `can_inplace_json_fast_path`/`can_inplace_yaml_fast_path` and
    // `can_slurp_fast_path` below, not `is_m2_streamable` itself (so the
    // plain stdout M2 path, `can_json_fast_path`/`can_yaml_fast_path`, is
    // untouched -- see why below).
    //
    // Neither M2 fast-path streamer (nor `YamlIndex`'s underlying
    // flow-sequence/flow-mapping grammar, which legitimately allows a
    // trailing `,` -- unlike JSON's) validates for a malformed stray/
    // trailing `,` the way `#2262`'s now-fixed
    // `to_owned_canonicalizing_numbers_at_depth` (the `--slurp`/
    // `--eval-all`/`--inplace` DOM bridge) does. Confirmed live before
    // this fix, both destructive and non-destructive:
    // ```console
    // $ printf '[1,]' > f.json && succinctly yq -i --input-format json '.' f.json; cat f.json
    // - 1                                              # WRONG -- file rewritten with a "healed" value
    // $ echo '[1,]' | succinctly yq --slurp --input-format json -o json '.'
    // [[1]]                                             # WRONG -- exit 0, no error
    // ```
    // real yq (`-i`) refuses and leaves the file byte-for-byte untouched;
    // `eval-all -p json` similarly rejects the array case outright.
    //
    // `#2262`'s own fix reaches only the *DOM* bridge
    // (`to_owned_canonicalizing_numbers_at_depth`) -- reached by
    // `--slurp`/`--inplace` only when `can_slurp_fast_path`/
    // `can_inplace_fast_path` is `false`, confirmed live: declining the
    // fast path for `--inplace` already routes through `parse_input`
    // (this same function) via the `else` arm a few hundred lines below,
    // and `--slurp`'s own `else` arm does too -- both correctly reject a
    // malformed document today when forced onto that arm by a
    // non-M2-streamable filter (`. + []`, `.[0]`). Declining the *fast*
    // path specifically for JSON-sourced input therefore closes this gap
    // completely for both, with no further changes needed to either
    // `else` arm.
    //
    // The plain stdout path (`can_json_fast_path`/`can_yaml_fast_path`)
    // is deliberately NOT gated by this: its own `else` arm is
    // `evaluate_yaml_direct_filtered` (`#1398`'s cursor-native evaluator,
    // used for every ordinary `succinctly yq --input-format json` filter
    // regardless of M2 eligibility, not just non-m2-streamable ones) --
    // which routes JSON through the identical `YamlIndex`/
    // `mark_json_sourced` flow-grammar path and has the *same* gap
    // (confirmed live: `succinctly yq --input-format json -o json '.[0]'`
    // on `[1,]` also wrongly returns `1` at exit 0, with no `--slurp`/
    // `--inplace` involved at all). Declining `can_json_fast_path`/
    // `can_yaml_fast_path` here would cost M2's performance for JSON
    // input with zero correctness gain, since the fallback shares the
    // identical validation gap -- a real, pre-existing issue, broader
    // than and independent of `#2276`'s `--slurp`/`--inplace` finding,
    // filed separately rather than folded in here.
    //
    // Since #4394 this is a property of the run's *decoder*, which real yq picks
    // from the first file's extension for every file, so there is no mixed-format
    // run left for a run-wide boolean to be conservative about: `a.yaml b.json`
    // is all YAML (and keeps the fast paths), `b.json a.yaml` is all JSON (and
    // fails on the YAML file). The collateral cost this comment used to spell
    // out -- a JSON file anywhere in a `-i` run collapsing a YAML file's
    // duplicate keys -- now arises only for a JSON *first* file, where yq has the
    // same decoder; pinned by
    // `test_yq_inplace_mixed_yaml_json_files_keeps_yaml_duplicate_keys_2276`.
    // One decoder serves the whole run (#4394), so this is a property of the
    // first file, not an `any` over all of them.
    let any_input_is_json =
        resolve_run_input_format(args.input_format, &input_files) == InputFormat::Json;
    // #2276 review: one shared term for the three JSON-declining gates
    // below (`can_inplace_json_fast_path`/`can_inplace_yaml_fast_path`/
    // `can_slurp_fast_path`) to `&&` in, rather than `&& !any_input_is_json`
    // copy-pasted into each one separately -- this crate's own "duplicated
    // predicates diverge silently" lesson (#106: three copies of one
    // predicate, one of them quadratic) applies just as much to a boolean
    // gate as to an algorithm: a future change to what "safe for this fast
    // path" means only needs one edit here instead of three kept in sync
    // by hand. Positively named (unlike `any_input_is_json` itself, which
    // reads naturally as `!any_input_is_json` at its own two other call
    // sites -- `is_m2_streamable`'s doc comment and `mark_json_sourced`'s
    // conditionals -- but awkwardly as a double negative at every gate
    // below).
    let fast_path_json_comma_safe = !any_input_is_json;
    // pretty_print isn't implemented by the cursor streamers, so it still
    // falls back to the DOM path, unchanged, rather than silently ignoring
    // the flag the way compact mode already does today. `sort_keys` and
    // `tab` (#733) are implemented directly by the cursor/lazy streamers —
    // see `IndentSpec` and the `sort_keys` parameter threaded through
    // `DocumentCursor::stream_json`/`stream_yaml` and `GenericResult::
    // stream_json`/`stream_yaml` — so routing them through the DOM would
    // needlessly reintroduce #442's duplicate-mapping-key collapse
    // (`OwnedValue::Object`'s `IndexMap` cannot represent duplicate keys).
    // pretty_print's DOM-path rendering is currently indistinguishable from
    // the default (style preservation doesn't exist yet — #707); routing it
    // through DOM now gives it a single seam to implement real
    // style-clearing against once #707 lands (#705).
    //
    // `can_stream_pretty_or_colored` gates every M2 fast path below,
    // stdout, `--slurp`, and `--inplace` alike: color, when requested, is
    // handled by `stream_maybe_colored` running the (still
    // duplicate-key-safe) cursor-streamed output through the existing
    // `colorize_yaml`/`colorize_json` re-lexers as it is written (#808),
    // rather than falling back to the DOM/IndexMap path that would collapse
    // duplicate mapping keys (#442, #748, #809).
    // `-c` (#7025) is written by the DOM emitter alone: none of the cursor streamers knows a
    // sequence indented by less than a whole step, so a `-c` run builds the document where the
    // same filter streams it. The name says what the gate was written for; this is the second
    // flag that keeps a run off the streamers.
    let can_stream_pretty_or_colored = !args.pretty_print
        && !node_info::enabled()
        && !args.yaml_compact_seq_indent
        && !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
    // `--ascii-output` no longer appears here (#1700). It used to gate the
    // whole disjunction (#1693) because no M2 JSON streamer could escape
    // non-ASCII, leaving the DOM path (`output_value`) as the only correct
    // renderer -- which cost the flag its duplicate mapping keys, since an
    // `OwnedValue::Object`'s `IndexMap` cannot represent them (#442/#748/
    // #809). That was a real, shipped data loss (`{"a":1,"a":2}` rendered
    // as `{"a":2}`), not merely a slower path.
    //
    // The escaping now happens at the sink instead, via `json_ascii!` at
    // every JSON write route in this file, so the streamers stay untouched
    // and `--ascii-output` keeps correct escaping and duplicate-key safety
    // at once. #1700 itself proposed threading an `ascii` flag into the
    // streamers; the sink adapter is sound for a stronger reason than any
    // such flag would be -- outside a string literal JSON's grammar admits
    // only ASCII, so every non-ASCII character in the stream is string
    // content by construction. See `AsciiEscapeWriter` (`src/jq/escape.rs`)
    // for that argument in full, and for why it also leaves
    // the streaming string writer's SIMD scan (`write_json_body_yq`'s,
    // #2663) compiled exactly as before.
    //
    // Extracted into one local (rather than repeating the expression at
    // `can_json_fast_path`, `can_inplace_json_fast_path`, and
    // `can_slurp_fast_path`'s JSON arm) per /code-review on #1693's own PR:
    // `can_slurp_fast_path` originally diverged from this exact predicate
    // because #1577 copied it by hand instead of sharing it.
    // `!output_config.raw_output` (#1715): none of the M2 JSON streamers
    // consult `raw_output` at all, so `-r` (which sets it, see
    // `OutputConfig::from_args`; `-0` and `-j` do not, #1996, #1731) fails to strip JSON string
    // quoting on this path -- unlike the DOM path's `output_value`, whose
    // `if config.raw_output { if let OwnedValue::String(s) = value ... }`
    // arm handles it correctly. Excluded from fast-path eligibility here
    // rather than fixed inside the streamers themselves: the real fix needs
    // `GenericResult::stream_json`/`YamlCursor::stream_json` to special-case
    // a lone string value the same way, which is nontrivial for the
    // multi-result evaluated case (`stream_json` owns the whole per-value
    // streaming+separator logic internally) -- this is the low-risk
    // direction the issue itself names, giving up the fast path's
    // performance advantage only for this one flag combination rather than
    // risk a wrong fix to the streamers. Same reasoning YAML never needed:
    // YAML's own scalar rendering is already unquoted by default (`-r`-like
    // even without `-r`), so `can_yaml_fast_path` never had this gap.
    let can_stream_json_output_style =
        !output_config.raw_output && (output_config.compact || can_stream_pretty_or_colored);
    let can_json_fast_path = (is_m2_streamable || streams_nodes || is_m2_streamable_comma)
        && can_stream_json_output_style
        && output_config.output_format == OutputFormat::Json
        && !args.null_input
        && !args.raw_input
        && !args.slurp
        && !args.inplace
        && args.front_matter.is_none()
        && split_expr.is_none()
        && !args.eval_all
        && context.named.is_empty();
    // #2606: unlike the JSON gate above, this one never OR's in
    // `output_config.compact` -- `-I0` no longer means "compact" for YAML
    // (it means 4-space indent, matching real yq's own go-yaml dependency),
    // so `can_stream_pretty_or_colored` (`!args.pretty_print`) alone
    // decides: `-P` always forces the DOM/style-clearing path regardless of
    // `-I`, and everything else still takes the fast path. Before this,
    // `-I0 -P` wrongly stayed on the fast path (`compact` was true), so
    // `-P` never reached its own style-clearing DOM route when combined
    // with `-I0` -- confirmed live, `-I0 -P` on flow-style input left it
    // as flow instead of expanding to block style the way real yq does.
    let can_yaml_fast_path = (is_m2_streamable || streams_nodes || is_m2_streamable_comma)
        && can_stream_pretty_or_colored
        && output_config.output_format == OutputFormat::Yaml
        && !args.null_input
        && !args.raw_input
        && !args.slurp
        && !args.inplace
        && args.front_matter.is_none()
        && split_expr.is_none()
        && !args.eval_all
        && context.named.is_empty();
    let can_fast_path = can_json_fast_path || can_yaml_fast_path;

    // `--inplace`'s own copy of the M2 gate (#478): identical conditions to
    // `can_json_fast_path`/`can_yaml_fast_path` above, but requiring
    // `args.inplace` instead of excluding it. Kept as a separate pair rather
    // than folding into the gate above because inplace output targets a
    // per-file buffer (then `fs::write`), not the shared stdout `writer`
    // the block below uses — the two loops have different write targets and
    // per-file `---` separator resets, so they stay as distinct branches
    // that happen to share the same underlying `stream_cursor!` macro. Color
    // no longer excludes the fast path here (#809): the inplace write loop
    // below passes `false` as `stream_cursor!`'s `$use_color` argument (and
    // shadows `output_config.use_color` to `false` for its own DOM-branch
    // writes), so `-C` reaching the fast path still never writes ANSI to
    // disk, but no longer forces a fallback to the duplicate-key-collapsing
    // DOM path either.
    // Shares `can_json_fast_path`'s `can_stream_json_output_style` above.
    //
    // `fast_path_json_comma_safe` (#2276, see its own doc comment above):
    // unlike `can_json_fast_path`/`can_yaml_fast_path`, this gate's `else`
    // arm is `parse_input_m2_parity` -- the DOM bridge #2262 fixed, now
    // depth-checked to match too (#2276 review) -- so declining it for
    // JSON-sourced input actually closes the comma-gap validation hole
    // rather than just moving it to an equally-unvalidated fallback.
    let can_inplace_json_fast_path = is_m2_streamable
        && fast_path_json_comma_safe
        && can_stream_json_output_style
        && output_config.output_format == OutputFormat::Json
        && !args.null_input
        && !args.raw_input
        && args.inplace
        && args.front_matter.is_none()
        && context.named.is_empty();
    // #2606: same reasoning as `can_yaml_fast_path` above -- `-I0` no
    // longer implies "compact" for YAML.
    let can_inplace_yaml_fast_path = is_m2_streamable
        && fast_path_json_comma_safe
        && can_stream_pretty_or_colored
        && output_config.output_format == OutputFormat::Yaml
        && !args.null_input
        && !args.raw_input
        && args.inplace
        && args.front_matter.is_none()
        && context.named.is_empty();
    let can_inplace_fast_path = can_inplace_json_fast_path || can_inplace_yaml_fast_path;

    // `--slurp`'s fast path (#478, extended to `-o=json` by #1577) is
    // narrower than the two gates above: scoped to plain identity only
    // (`is_identity`, not the broader `is_m2_streamable` set), since a
    // non-trivial filter over the slurped array needs real evaluation.
    // Color no longer excludes this gate either (#809): the call site wraps
    // `stream_yaml_sequence`/`stream_json_sequence` in `stream_maybe_colored`,
    // same as the stdout/inplace paths. Unlike the other gates above, this
    // one never OR's in `output_config.compact` for YAML -- preserved as-is
    // from before #1577.
    //
    // The JSON arm shares `can_json_fast_path`'s `can_stream_json_output_style`
    // above, which is what keeps all three JSON gates in step -- #1693 had to
    // fix each of them for `--ascii-output` separately before that local
    // existed, and #1700 then removed the flag from the predicate entirely
    // once the escaping moved to the sink. This route's own `json_ascii!`
    // wrap is on its `stream_json_sequence` call below.
    //
    // `fast_path_json_comma_safe` (#2276, see its own doc comment above):
    // same reasoning as `can_inplace_fast_path`'s identical addition --
    // this gate's `else` arm is `parse_input_m2_parity` too, so declining
    // here for JSON-sourced input actually closes the comma-gap hole.
    let can_slurp_fast_path = is_identity
        && fast_path_json_comma_safe
        && match output_config.output_format {
            OutputFormat::Json => can_stream_json_output_style,
            OutputFormat::Yaml => can_stream_pretty_or_colored,
            _ => false,
        }
        && !args.null_input
        && !args.raw_input
        && args.front_matter.is_none()
        && context.named.is_empty();

    // Indent width/unit for the fast path's streamers. YAML's width table
    // (`0 -> 4`, `1 -> 2`, `2..=9 -> n`, `>= 10 -> 2`; `--tab` always one
    // tab per level) is `IndentSpec::for_yaml`'s rule -- shared with
    // `OutputConfig::compute_indent_str`'s DOM-path equivalent above,
    // previously an independently hand-encoded copy of the identical
    // formula (#1685, #2606). JSON has no such table: `-I0` means
    // compact/flow and `-I1` genuinely means a literal 1-space step, for
    // both real yq and
    // succinctly today (verified live: `-I1 -o=json` indents 1/2/3 spaces
    // per level in real yq, not clamped) -- `--tab` still means one tab per
    // level regardless of format, so `json_indent` threads `args.tab`
    // through its own `unit` the same way `yaml_indent`'s does.
    let indent_unit: char = if args.tab { '\t' } else { ' ' };
    let yaml_indent = IndentSpec::for_yaml(args.indent, args.tab);
    let json_indent_spaces: usize = if args.tab { 1 } else { args.indent as usize };
    let json_indent = IndentSpec {
        width: json_indent_spaces,
        unit: indent_unit,
    };
    let sort_keys = args.sort_keys;

    // Helper macro to stream cursor results (avoiding closure borrow issues).
    // Defined here (rather than inside the `if can_fast_path` block below) so
    // both the stdout M2 path and `--inplace`'s fast path (#478) can reuse
    // it. `$is_yaml`/`$use_color` are threaded through explicitly rather than
    // closing over `can_yaml_fast_path`/`output_config.use_color` by name:
    // both of those differ per call site (`--inplace` always forces color
    // off, #809), and — unlike `yaml_doc_streamed`/`any_truthy`/`sink`,
    // which each call site's enclosing block declares fresh right before
    // invoking this macro — `output_config` already existed when this macro
    // was *defined*, so a `let output_config = ...` shadow introduced later,
    // at a given call site, is invisible to a bare (non-`$`) reference here:
    // `macro_rules!` resolves such free identifiers against whatever was in
    // scope at definition time, not at each expansion site. `$fragment:expr`
    // parameters don't have that problem — they always evaluate in the
    // caller's own scope — hence passing color as `$use_color:expr`.
    // `no_doc`/`nul_output` need the same `$fragment:expr`
    // treatment (#1699, #1701 code review), even though nothing currently
    // shadows either of them to a different value the way `--inplace` does for
    // `.use_color` (every `OutputConfig::for_source` copies both
    // through unchanged) -- a bare reference would only be safe by that
    // coincidence, and would silently read the wrong value the day
    // something *does* start varying one of them per source/file. Threaded
    // as one `$output_config:expr` (not three more individually-named bool
    // params) per repeated `/code-review` feedback on both issues: #1699
    // added one bool param this way, #1701 nearly added two more on top of
    // it, and every reviewer who looked at the growing positional-bool list
    // flagged the same risk -- a future call site transposing two same-typed
    // `bool` arguments compiles silently and inverts behavior. Reading the
    // three fields off one passed-by-caller-scope config value removes that
    // risk without losing the per-call-site-shadow safety `$use_color`
    // still needs its own parameter for (it, unlike these three, really is
    // overridden per call site).
    macro_rules! stream_cursor {
        ($cursor:expr, $writer:expr, $is_yaml:expr, $doc_streamed:expr, $use_color:expr, $output_config:expr) => {{
            let _tostring_style = (!is_identity).then(jq::tostring_style::enter);
            let terminator = terminator_from_config(&$output_config);
            if $is_yaml {
                // M2 YAML path: YAML output streaming
                if is_identity {
                    // P9 path: stream directly without evaluation.
                    // `stream_yaml_as_document` (not `stream_yaml`) since
                    // `$cursor` here is the whole document being
                    // redisplayed as itself - its own trailing comment,
                    // if any, must be kept (#710).
                    //
                    // #1709, #8522: defer `---` into `stream_maybe_colored`'s
                    // sink so a document that fails before writing any bytes
                    // (a NUL check under `-0` or a byte-0 decode failure)
                    // leaves no stray separator. An empty document that
                    // succeeds settles the separator at the end of the render
                    // closure below before its terminator is written.
                    let separator = Some(DocSeparatorArgs {
                        doc_streamed: $doc_streamed,
                        no_doc: $output_config.no_doc,
                        own_marker: DocumentCursor::prints_header_marker(&$cursor),
                    });
                    // No result ended here -- the terminator is written
                    // directly to `$writer` below, after the colorizer has
                    // closed its last span (#1708).
                    // #8201: under `--unwrapScalar=false` the empty scalar after the header is
                    // printed as a node, which ends a line of its own (see `NO_WRAPPED_EMPTY_LINE`).
                    let header_only = $cursor.is_header_only_document()
                        && (!WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst)
                            || NO_WRAPPED_EMPTY_LINE.with(Cell::get));
                    let rendered = stream_maybe_colored(
                        $writer,
                        $use_color,
                        terminator,
                        separator,
                        ColorSyntax::Yaml,
                        |out| {
                            $cursor.stream_yaml_as_document(out, yaml_indent, sort_keys)?;
                            // #5721: under `-0` the NUL replaces the header's line break.
                            if header_only && terminator == Terminator::Nul {
                                if let ColorSink::NulChecked(sink) = out {
                                    sink.drop_header_break();
                                }
                            }
                            out.settle_separator().map_err(StreamFailure::from)?;
                            Ok(())
                        },
                    )?;
                    // #1615: this identity/P9 branch skips evaluation, so it
                    // has no `StreamStats` to carry a diagnostic -- route the
                    // decode failure to the same sink the evaluated branch
                    // reaches via `absorb_stream_stats`.
                    if let Err(e) = rendered {
                        report_stream_decode_failure(&mut sink, &e);
                        stream_truncated.set(true);
                    } else {
                        // #2795 review: a header-only document's own
                        // verbatim header already ends in its own captured
                        // line break -- see `is_header_only_document`'s doc
                        // comment -- so adding this terminator on top would
                        // double-terminate it, printing a spurious blank
                        // line real yq never has.
                        if !header_only || terminator == Terminator::Nul {
                            terminator.write_io($writer)?;
                        }
                        // Streaming skips evaluation, so inspect the document
                        // value directly to keep `-e` falsy tracking (#178).
                        if args.exit_status {
                            // yq's `-e` rule (#8181); a document is never an alias.
                            any_truthy |= !$cursor.is_yq_no_match(true);
                        }
                        if check_inplace_yaml_readback
                            && !stream_emitted_string.get()
                            && document_value_is_string(&$cursor.value())
                        {
                            stream_emitted_string.set(true);
                        }
                    }
                } else {
                    // M2 YAML path: evaluate and stream YAML results
                    //
                    // Collapsed via `discard_yq_partial_prefix` (#2392)
                    // immediately, before `produces_output()` below is ever
                    // consulted -- a `Partial(_, Break)` must answer `false`
                    // there just like a bare `Break` already does, not the
                    // unconditional `true` a raw `Partial` would give.
                    // #5283: a streamed comma is its branches, one `stream_cursor!` result each; only the
                    // first that produces output may write the document's `---`.
                    let mut doc_has_output = false;
                    let errors_before = sink.program_error_count();
                    // #2427: yq's printer separates results by their own document and file.
                    let per_result_origin =
                        per_result_origin && !streams_nodes && !$output_config.no_doc;
                    let origins_route = per_result_origin
                        && (m2_file_index.get() > 0
                            || DocumentCursor::document_index(&$cursor).is_some_and(|d| d > 0));
                    let (branch_results, mut result_origins) = if origins_route {
                        results_with_origins(&program.expr, $cursor)
                    } else {
                        (
                            stream_branch_results(&stream_branches, $cursor, streams_nodes),
                            Vec::new().into_iter(),
                        )
                    };
                    for result in branch_results {
                        let origin = result_origins.next();
                        // Separated as yq's printer would (#2427), whatever was printed before.
                        let mut origin_separates =
                            origin.is_some_and(|origin| printed_origins.separates(origin));
                        // A throwaway flag once the document has output: `emit_yaml_doc_separator` sets it.
                        // Not when every result is separated (#2427): each branch writes its own.
                        let mut comma_dummy = false;
                        let doc_streamed_ref: &mut bool = if origin.is_some() {
                            &mut origin_separates
                        } else if doc_has_output && !separate_every_result() {
                            &mut comma_dummy
                        } else {
                            $doc_streamed
                        };
                        // A result that fails prints the diagnostic and nothing else, not even a document
                        // separator ahead of it: a comma's failed branch (#5283), a document whose result
                        // raises eagerly, or a lazy result (`LazySeq`, `LazyObject`, ...) that fails while
                        // draining (#8522), where yq stops the run with no `---` after the last document it
                        // printed.
                        let produces_output = result.produces_output() && !result.is_failure();
                        // `produces_output` is an exhaustive match on
                        // `GenericResult`, not a hand-maintained exclusion
                        // list — a halt/halt_error (#791) with no prior
                        // output (`GenericResult::Halt`) answers `false`
                        // there; an output-bearing halt
                        // (`GenericResult::Partial`) answers `true`.
                        //
                        // #1709, #8522: `result.produces_output()` predicts the
                        // STRUCTURE of the result, not whether a lazy result
                        // (`map(...)`) will succeed without raising or whether
                        // a `-0` result will survive the NUL check, so the
                        // separator is always settled lazily inside
                        // `stream_maybe_colored`'s sink once real output reaches
                        // it. Still gated on `produces_output` (#1709): a
                        // document producing zero results never offers a
                        // separator opportunity at all.
                        let separator = produces_output.then_some(DocSeparatorArgs {
                            doc_streamed: doc_streamed_ref,
                            no_doc: $output_config.no_doc,
                            own_marker: result_opens_with_marker(&result),
                        });
                        // #1708: the per-result terminator write runs *inside*
                        // this render callback, so it goes through the sink's
                        // `write_result_terminator`: when colorizing, that
                        // closes whatever color span is open at the result's
                        // end before writing the real terminator. The
                        // non-colored path writes the real terminator
                        // directly.
                        // #4926: a sort/reverse/unique of the document's own sequence keeps the
                        // comment block above it, which the items' streaming has no node to read.
                        let reordered_head =
                            reorders_root_sequence && matches!(result, GenericResult::LazySeq(_));
                        // #6986: a `map` over a flow-style node is written in flow, as yq writes
                        // it: width 0 is the streamers' flow layout (`IndentSpec::is_compact`).
                        let result_indent = if matches!(result, GenericResult::LazySeq(_))
                            && map_read_nav.as_ref().is_some_and(|nav| {
                                flow_collection_target(nav.as_ref(), $cursor).is_some()
                            }) {
                            IndentSpec {
                                width: 0,
                                unit: yaml_indent.unit,
                            }
                        } else {
                            yaml_indent
                        };
                        let stats = stream_maybe_colored(
                            $writer,
                            $use_color,
                            terminator,
                            separator,
                            ColorSyntax::Yaml,
                            |out| {
                                if reordered_head {
                                    $cursor
                                        .stream_reordered_sequence_head(out)
                                        .map_err(StreamFailure::from)?;
                                }
                                if scalar_document_head {
                                    $cursor
                                        .stream_scalar_document_head(out)
                                        .map_err(StreamFailure::from)?;
                                }
                                result
                                    .stream_yaml_terminating::<_, YqSemantics>(
                                        out,
                                        result_indent,
                                        sort_keys,
                                        // #5721: a header-only document's own line break ends
                                        // it; a NUL replaces that break.
                                        Some(&mut |w: &mut ColorSink<'_, _>| {
                                            w.end_header_only_result(terminator)
                                        }),
                                        |w| w.write_result_terminator(terminator),
                                    )
                                    .map_err(StreamFailure::from)
                            },
                        )?;
                        // `GenericResult::stream_yaml` reports a decode failure
                        // through `stats.error`, not by failing, so the outer
                        // `Result` is only ever `Ok` here. Handled rather than
                        // `unwrap_or_default()`ed anyway (#1615): defaulting would
                        // discard the diagnostic and exit 0, re-creating the exact
                        // silent swallow this change closes, if a future streamer
                        // ever did return `Decode` from this arm.
                        let stats = match stats {
                            Ok(stats) => stats,
                            Err(e) => {
                                report_stream_decode_failure(&mut sink, &e);
                                stream_truncated.set(true);
                                Default::default()
                            }
                        };
                        if stats.count > 0 || stats.truncated {
                            doc_has_output = true;
                        }
                        if per_result_origin && stats.count > 0 {
                            // The first file's first document's results are all of document 0 and
                            // file 0.
                            printed_origins.printed(origin.unwrap_or(jq::ResultOrigin {
                                document: 0,
                                file: 0,
                                detached: false,
                            }));
                            *$doc_streamed = true;
                        }
                        if check_inplace_yaml_readback
                            && !stream_emitted_string.get()
                            && stats.count > 0
                            && generic_result_has_top_level_string(&result)
                        {
                            stream_emitted_string.set(true);
                        }
                        any_truthy |= stats.any_truthy;
                        absorb_stream_stats(&mut sink, &stats);
                        // #1615: an evaluated result can be a *container* holding
                        // an undecodable scalar, in which case the cursor stream
                        // is already part-written when it fails -- same truncation
                        // the identity branches produce, so it needs the same
                        // stop. Gated on `truncated`, never on `stats.error`: an
                        // ordinary uncaught error writes nothing to `out`, so it
                        // leaves nothing unterminated; the caller ends the run on
                        // one the program raised (`eval_error_ends_run!`, #2810).
                        if stats.truncated {
                            stream_truncated.set(true);
                        }
                        if stream_truncated.get()
                            || sink.halted().is_some()
                            || sink.ends_run_since(errors_before)
                        {
                            break;
                        }
                    }
                }
            } else {
                // M2 path: JSON output streaming
                if is_identity {
                    // P9 path: stream directly without evaluation
                    // See the YAML identity branch above (#1615).
                    let rendered = stream_maybe_colored(
                        $writer,
                        $use_color,
                        terminator,
                        None,
                        ColorSyntax::Json,
                        |sink| {
                            json_ascii!($output_config.ascii_output, sink, |out| {
                                // Explicit `DocumentCursor::stream_json(...)`
                                // (not `$cursor.stream_json::<_, YqSemantics>(...)`): this
                                // macro body is shared by both `YamlCursor`
                                // and `JsonCursor` call sites, and only
                                // `YamlCursor` has an *inherent* method of
                                // this name (its own public
                                // `YamlCursor::stream_json`, unrelated to
                                // #1576's `JsonConvention` parameter) --
                                // inherent methods win method-call-syntax
                                // resolution over the trait unconditionally,
                                // so `$cursor.stream_json::<_, YqSemantics>(...)` would silently
                                // pick a different, 3-argument method there.
                                // The explicit trait call always reaches
                                // `DocumentCursor::stream_json` for both
                                // cursor types.
                                DocumentCursor::stream_json(
                                    &$cursor,
                                    out,
                                    json_indent,
                                    sort_keys,
                                    JsonConvention::Preserve,
                                )
                            })
                        },
                    )?;
                    if let Err(e) = rendered {
                        report_stream_decode_failure(&mut sink, &e);
                        stream_truncated.set(true);
                    } else {
                        terminator.write_io($writer)?;
                        // Streaming skips evaluation, so inspect the document
                        // value directly to keep `-e` falsy tracking (#178).
                        if args.exit_status {
                            // yq's `-e` rule (#8181); a document is never an alias.
                            any_truthy |= !$cursor.is_yq_no_match(true);
                        }
                    }
                } else {
                    // M2 path: evaluate and stream results
                    //
                    // Collapsed via `discard_yq_partial_prefix` (#2392); this
                    // branch never calls `produces_output()` (the 4th
                    // `stream_maybe_colored` arg below is a hardcoded
                    // `None`), so there's no ordering constraint here beyond
                    // preceding `stream_json` itself.
                    // #5283: see the YAML arm above.
                    let errors_before = sink.program_error_count();
                    let branch_results =
                        stream_branch_results(&stream_branches, $cursor, streams_nodes);
                    // #8669: a result sees the nodes an earlier one of this document wrote.
                    let _run = succinctly::yaml::JsonResultRun::enter();
                    for result in branch_results {
                        let stats = stream_maybe_colored(
                            $writer,
                            $use_color,
                            terminator,
                            None,
                            ColorSyntax::Json,
                            |sink| {
                                json_ascii!($output_config.ascii_output, sink, |out| {
                                    result
                                        .stream_json::<_, YqSemantics>(
                                            out,
                                            json_indent,
                                            sort_keys,
                                            JsonConvention::Preserve,
                                            |w| {
                                                // `Colored` feeds the raw
                                                // terminator byte to JSON's
                                                // colorizer (#1709, #808),
                                                // `Direct` writes it, and
                                                // `NulChecked` needs the dispatch
                                                // to trigger its per-result flush.
                                                // `dispatch_result_terminator`
                                                // (not `write_result_terminator`
                                                // directly) since `--ascii-output`
                                                // wraps `w` in `AsciiEscapeWriter`
                                                // here, which has no
                                                // `ColorSink`-specific methods of
                                                // its own.
                                                w.dispatch_result_terminator(terminator)
                                            },
                                        )
                                        .map_err(StreamFailure::from)
                                })
                            },
                        )?;
                        // See the YAML branch above (#1615).
                        let stats = match stats {
                            Ok(stats) => stats,
                            Err(e) => {
                                report_stream_decode_failure(&mut sink, &e);
                                stream_truncated.set(true);
                                Default::default()
                            }
                        };
                        any_truthy |= stats.any_truthy;
                        absorb_stream_stats(&mut sink, &stats);
                        // #1615: an evaluated result can be a *container* holding
                        // an undecodable scalar, in which case the cursor stream
                        // is already part-written when it fails -- same truncation
                        // the identity branches produce, so it needs the same
                        // stop. Gated on `truncated`, never on `stats.error`: an
                        // ordinary uncaught error writes nothing to `out`, so it
                        // leaves nothing unterminated; the caller ends the run on
                        // one the program raised (`eval_error_ends_run!`, #2810).
                        if stats.truncated {
                            stream_truncated.set(true);
                        }
                        if stream_truncated.get()
                            || sink.halted().is_some()
                            || sink.ends_run_since(errors_before)
                        {
                            break;
                        }
                    }
                }
            }
        }};
    }

    // #2810: real yq stops at the first error the program raises and reads no further document or
    // file, keeping what the earlier ones already printed. A decode failure (`stream_truncated`),
    // a resource cap and a `halt` are not that kind of error and have their own handling.
    macro_rules! eval_error_ends_run {
        () => {
            sink.halted().is_none() && !stream_truncated.get() && sink.ends_run_since(0)
        };
    }

    if can_fast_path {
        // M2 streaming fast path: evaluate expression and stream results directly
        // Track global document index across all files for --doc filtering
        let mut global_doc_index: usize = 0;
        // Whether any document has produced YAML output yet — drives `---`
        // separator placement between documents (#175).
        let mut yaml_doc_streamed = false;

        if input_files.is_empty() {
            let fmt = resolve_input_format(args.input_format, None);
            let (yaml_bytes, fmt, had_bom) = read_input_noting_empty_document(
                read_stdin()?,
                fmt,
                &input_files,
                0,
                args.front_matter.is_some(),
                true,
            )
            .unwrap_or_else(|| (Vec::new(), fmt, false));
            // #1616: a `-p json` document's invalid UTF-8, for JSON output.
            let yaml_bytes = substitute_json_utf8(yaml_bytes, fmt, args.output_format);
            if let Some(code) = yaml_validate_guard(&yaml_bytes, fmt, args.validate, None) {
                return Ok(code);
            }
            let (mut yaml_bytes, had_bom) = settle_bom_source(yaml_bytes, had_bom);
            let mut index = if fmt == InputFormat::Json {
                // #2279: see `evaluate_yaml_direct_filtered`'s own call.
                // #2839: several top-level values are several documents.
                let (index, stream) = build_json_sourced_streaming(&yaml_bytes)
                    .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
                if let Some(stream) = stream {
                    yaml_bytes = stream;
                }
                index
            } else {
                let (index, len) = build_yq_documents(&yaml_bytes, had_bom, false, None)
                    .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
                yaml_bytes.truncate(len);
                index
            };
            // #4987: yq's rendering of a mapping expands only an alias `<<` source.
            index.render_merges_through_aliases_only();
            note_synthesized_empty(&mut index); // #5008

            // #1350/#2486: `--sort-keys` has no soundness pass on the M2
            // fast path below -- fall back to the DOM evaluator (via
            // `program.expr`, so any M2-streamable filter gets its own
            // correct evaluation here, not just identity) for this whole
            // input, which already gets it right. `index` is already built
            // (this check costs nothing extra); the fallback itself is a
            // second parse of `yaml_bytes`, paid only where it is taken.
            if needs_dom_fallback(
                sort_keys,
                output_config.output_format,
                &index,
                &program.expr,
                &yaml_bytes,
            ) {
                // The fallback parses `yaml_bytes` again, so the first index is not kept beside it.
                drop(index);
                let doc_filter = args.document.map(|target| (target, global_doc_index));
                // Single stdin input, no further reads to filter -- unlike
                // the per-file loop's identical call below, `global_doc_index`
                // is never consulted again after this `return`.
                let _num_docs = stream_yaml_sort_keys_alias_fallback(
                    &mut writer,
                    &yaml_bytes,
                    &program.expr,
                    doc_filter,
                    &mut sink,
                    &output_config,
                    FallbackStreamState {
                        strip_style: args.pretty_print,
                        sort_keys,
                        doc_streamed: &mut yaml_doc_streamed,
                        any_truthy: &mut any_truthy,
                        after_bom: had_bom,
                    },
                )?;
                writer.flush()?;
                if let Some(code) = sink.halted() {
                    return Ok(code);
                }
                // No `write_terminator` here (unlike the P9 fast path's own
                // identity branch below): `output_value`, which
                // `stream_yaml_sort_keys_alias_fallback` calls per result,
                // already writes its own terminator after each one -- an
                // extra call here double-terminated every result (caught by
                // this fix's own tests). A sort of a mapping reports its refusal (a repeated
                // key) through the sink, which the exit code has to see (#4386).
                return Ok(run_exit_code(&sink, args.exit_status, any_truthy));
            }

            let root = index.root(&yaml_bytes);

            // Output each document using M2 streaming
            match root.value() {
                YamlValue::Sequence(mut docs) => {
                    while let Some((cursor, rest)) = docs.uncons_cursor() {
                        // Apply --doc filter if specified
                        let should_process = args
                            .document
                            .is_none_or(|target| global_doc_index == target);
                        if should_process {
                            stream_cursor!(
                                cursor,
                                &mut writer,
                                can_yaml_fast_path,
                                &mut yaml_doc_streamed,
                                output_config.use_color,
                                output_config
                            );
                            // #1615: a truncated identity render has no
                            // newline closing it, so continuing would weld the
                            // next document's `---` onto the cut-off line --
                            // producing output that reads back as valid YAML
                            // with a fabricated value (`b: ---`), which is
                            // worse than the silent `null` this change
                            // replaces. Real yq aborts the whole run on this
                            // input anyway.
                            if sink.halted().is_some() || stream_truncated.get() {
                                break;
                            }
                            if eval_error_ends_run!() {
                                break;
                            }
                        }
                        global_doc_index += 1;
                        docs = rest;
                    }
                }
                _ => {
                    // Single document case. Defensive fallback only: the root
                    // cursor (bp_pos 0) always reports the virtual document
                    // sequence, so documents — including #175 `---` separator
                    // handling — go through the Sequence arm above.
                    if args.document.is_none() || args.document == Some(0) {
                        if is_identity {
                            // P9 path for identity on single doc
                            let streamed_ok = if can_yaml_fast_path {
                                // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code, see the tolerated lines below"
                                // No result ended here -- `write_terminator`
                                // below writes directly, after the colored text (#1708).
                                stream_or_report(
                                    &mut writer,
                                    output_config.use_color,
                                    terminator_from_config(&output_config),
                                    &mut sink,
                                    ColorSyntax::Yaml, // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (see the tolerated arm below)"
                                    |out| root.stream_yaml_document(out, yaml_indent, sort_keys),
                                )?
                            } else {
                                stream_or_report(
                                    &mut writer,
                                    output_config.use_color,
                                    terminator_from_config(&output_config),
                                    &mut sink,
                                    ColorSyntax::Json, // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (see the tolerated arm below)"
                                    |sink| {
                                        json_ascii!(output_config.ascii_output, sink, |out| {
                                            root.stream_json_document(out, json_indent, sort_keys)
                                        })
                                    },
                                )?
                            };
                            if streamed_ok {
                                write_terminator(&mut writer, &output_config)?;
                                // `root` is the virtual document sequence; falsiness
                                // lives on the actual document value (#178).
                                if args.exit_status {
                                    // patchcov: coverage tolerate reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (documented above, verified in d4c03a6ca); only the formatting changed when `is_falsy()` dropped its `JsonConvention` parameter (#3222)"
                                    any_truthy |= root.first_child().is_some_and(|c| !c.is_falsy());
                                    // patchcov: coverage end
                                }
                            }
                        } else {
                            // M2 path: need to get the actual document cursor
                            if let Some(doc_cursor) = root.first_child() {
                                stream_cursor!(
                                    doc_cursor,
                                    &mut writer,
                                    can_yaml_fast_path,
                                    &mut yaml_doc_streamed,
                                    output_config.use_color,
                                    output_config
                                );
                            }
                        }
                    }
                }
            }
        } else {
            let run_input_format = resolve_run_input_format(args.input_format, &input_files);
            'm2_files: for (file_index, file_path) in input_files.iter().enumerate() {
                // #2839: yq stops reading at a stream's bad value, so later files are never read.
                if stream_tail_error_pending() {
                    break;
                }
                // #2427: `file_index` is a per-file constant on this path -- each
                // file is evaluated independently, so there is no combined
                // array whose top-level index could stand in for it. Real yq
                // stamps the number on every node as it decodes the file
                // (`pkg/yqlib/utils.go:60-89`); this scope is succinctly's
                // equivalent, and `yq 'file_index' f1 f2` prints `0` then `1`
                // on both binaries because of it.
                let path = Path::new(file_path);
                if is_drained_stdin_file_argument(path) {
                    continue;
                }
                // A later file's read failure can fire after `writer`
                // already buffered real output from earlier files in this
                // same loop (review of #1673, same class as the
                // `yaml_validate_guard`/`YamlIndex::build` returns just
                // below) -- `flush_then_err` keeps this error as the
                // reported one even if the flush also fails.
                let (yaml_bytes, fmt, had_bom) = match read_file(path, file_index) {
                    Ok(bytes) => match read_input_noting_empty_document(
                        bytes,
                        // #4394: the first file's extension decides for all of them.
                        run_input_format,
                        &input_files,
                        file_index,
                        args.front_matter.is_some(),
                        glue_leading_marker_for(args.eval_all, file_index),
                    ) {
                        Some(read) => read,
                        None => continue,
                    },
                    Err(e) => return flush_then_err(&mut writer, e),
                };
                // #5721: entered once the file is read, which is when the run learns whether
                // its document is the synthesized empty one (that has no file to name).
                let _file_index_scope = file_index_scope_for(file_index);
                m2_file_index.set(file_index);
                // #2427: a file after the first printed result's separates every result.
                let _every_result =
                    SeparateEveryResult::enter(results_are_input_documents && yaml_doc_streamed);
                // #1616: see the stdin block above.
                let yaml_bytes = substitute_json_utf8(yaml_bytes, fmt, args.output_format);
                if let Some(code) =
                    yaml_validate_guard(&yaml_bytes, fmt, args.validate, Some(file_path))
                {
                    // Sibling of jq_runner.rs's identical fix (#1563): a
                    // later file's validation failure can fire after
                    // `writer` already buffered real output from earlier
                    // files in this same `'m2_files` loop. The halt case
                    // just above (`break 'm2_files`) reaches this
                    // function's own tail `writer.flush()?` by falling
                    // through; this early `return` doesn't, and used to
                    // rely on `writer`'s `Drop` impl instead -- which
                    // silently swallows a flush error rather than
                    // propagating it.
                    writer.flush()?;
                    return Ok(code);
                }
                // #2279: see `evaluate_yaml_direct_filtered`'s own call.
                let (mut yaml_bytes, had_bom) = settle_bom_source(yaml_bytes, had_bom);
                let built = if fmt == InputFormat::Json {
                    build_json_sourced_streaming(&yaml_bytes).map(|(index, stream)| {
                        if let Some(stream) = stream {
                            yaml_bytes = stream;
                        }
                        index
                    })
                } else {
                    let controls_no_head = !glue_leading_marker_for(args.eval_all, file_index);
                    build_yq_documents(&yaml_bytes, had_bom, controls_no_head, Some(file_path)).map(
                        |(index, len)| {
                            yaml_bytes.truncate(len);
                            index
                        },
                    )
                };
                let mut index = match built {
                    Ok(index) => index,
                    Err(e) => {
                        let e = anyhow::anyhow!("YAML parse error in {file_path}: {e}");
                        return flush_then_err(&mut writer, e);
                    }
                };
                index.render_merges_through_aliases_only(); // #4987, see the stdin site
                note_synthesized_empty(&mut index); // #5008

                // #1350/#2486: see the stdin branch's identical check above
                // for the full rationale.
                if needs_dom_fallback(
                    sort_keys,
                    output_config.output_format,
                    &index,
                    &program.expr,
                    &yaml_bytes,
                ) {
                    // The fallback parses `yaml_bytes` again, so the first index is not kept beside it.
                    drop(index);
                    let doc_filter = args.document.map(|target| (target, global_doc_index));
                    let num_docs = stream_yaml_sort_keys_alias_fallback(
                        &mut writer,
                        &yaml_bytes,
                        &program.expr,
                        doc_filter,
                        &mut sink,
                        &output_config,
                        FallbackStreamState {
                            strip_style: args.pretty_print,
                            sort_keys,
                            doc_streamed: &mut yaml_doc_streamed,
                            any_truthy: &mut any_truthy,
                            after_bom: had_bom,
                        },
                    )?;
                    global_doc_index += num_docs;
                    if sink.halted().is_some() || stream_truncated.get() || eval_error_ends_run!() {
                        break 'm2_files;
                    }
                    continue 'm2_files;
                }

                let root = index.root(&yaml_bytes);

                match root.value() {
                    YamlValue::Sequence(mut docs) => {
                        while let Some((cursor, rest)) = docs.uncons_cursor() {
                            // Apply --doc filter if specified
                            let should_process = args
                                .document
                                .is_none_or(|target| global_doc_index == target);
                            if should_process {
                                stream_cursor!(
                                    cursor,
                                    &mut writer,
                                    can_yaml_fast_path,
                                    &mut yaml_doc_streamed,
                                    output_config.use_color,
                                    output_config
                                );
                                // Halt outranks every remaining document and
                                // file (#791): without this, a `halt` nested
                                // inside `first(...)`/`last(...)`/a computed
                                // index — the only shapes that reach the M2
                                // path with a halt at all, see
                                // `can_use_m2_streaming` — would keep
                                // streaming further documents and files
                                // instead of stopping immediately.
                                // #1615: see the `Sequence` arm's note above.
                                if sink.halted().is_some()
                                    || stream_truncated.get()
                                    || eval_error_ends_run!()
                                {
                                    break 'm2_files;
                                }
                            }
                            global_doc_index += 1;
                            docs = rest;
                        }
                    }
                    _ => {
                        // Single document case. Defensive fallback only: the
                        // root cursor (bp_pos 0) always reports the virtual
                        // document sequence, so documents — including #175
                        // `---` separator handling — go through the Sequence
                        // arm above.
                        let should_process = args
                            .document
                            .is_none_or(|target| global_doc_index == target);
                        if should_process {
                            if is_identity {
                                // P9 path for identity on single doc
                                let streamed_ok = if can_yaml_fast_path {
                                    // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code, see the tolerated lines below"
                                    // No result ended here -- `write_terminator`
                                    // below writes directly, after the colored text (#1708).
                                    stream_or_report(
                                        &mut writer,
                                        output_config.use_color,
                                        terminator_from_config(&output_config),
                                        &mut sink,
                                        ColorSyntax::Yaml, // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (see the tolerated arm below)"
                                        |out| {
                                            root.stream_yaml_document(out, yaml_indent, sort_keys)
                                        },
                                    )?
                                } else {
                                    stream_or_report(
                                        &mut writer,
                                        output_config.use_color,
                                        terminator_from_config(&output_config),
                                        &mut sink,
                                        ColorSyntax::Json, // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (see the tolerated arm below)"
                                        |sink| {
                                            json_ascii!(output_config.ascii_output, sink, |out| {
                                                root.stream_json_document(
                                                    out,
                                                    json_indent,
                                                    sort_keys,
                                                )
                                            })
                                        },
                                    )?
                                };
                                if streamed_ok {
                                    write_terminator(&mut writer, &output_config)?;
                                    // `root` is the virtual document sequence;
                                    // falsiness lives on the actual document
                                    // value (#178).
                                    // patchcov: coverage tolerate reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (documented above, verified in d4c03a6ca); only the formatting changed when `is_falsy()` dropped its `JsonConvention` parameter (#3222)"
                                    if args.exit_status {
                                        any_truthy |=
                                            root.first_child().is_some_and(|c| !c.is_falsy());
                                    }
                                    // patchcov: coverage end
                                }
                            } else {
                                // M2 path: need to get the actual document cursor
                                if let Some(doc_cursor) = root.first_child() {
                                    stream_cursor!(
                                        doc_cursor,
                                        &mut writer,
                                        can_yaml_fast_path,
                                        &mut yaml_doc_streamed,
                                        output_config.use_color,
                                        output_config
                                    );
                                    // See the matching check in the `Sequence` arm above.
                                    // #1615 adds the truncation term.
                                    if sink.halted().is_some()
                                        || stream_truncated.get()
                                        || eval_error_ends_run!()
                                    {
                                        break 'm2_files;
                                    }
                                }
                            }
                        }
                        global_doc_index += 1;
                    }
                }
            }
        }
    } else if args.eval_all && !eval_all_per_document {
        // Handle --eval-all: evaluate the filter once over the list of every
        // document of every file, exposing `file_index`/`fileIndex`/`fi`
        // (#715). Input-gathering mirrors --slurp's DOM path (all_docs
        // collection), but tracks each document's origin file and
        // within-file document index alongside it, and evaluates via
        // `eval_documents_together` -- which builds one context-list entry
        // per document rather than handing the expression an array of them
        // (#2427). `--front-matter` is rejected in combination above, so
        // every gathered body is `None` here.
        let (input_sources, validate_exit_code) = match eval_all_pregathered.take() {
            Some(gathered) => gathered,
            None => gather_input_sources(
                &input_files,
                args.input_format,
                args.front_matter,
                args.validate,
                args.output_format,
                args.eval_all,
                false,
            )?,
        };
        if let Some(code) = validate_exit_code {
            // #1564: --eval-all combines every source into one evaluation
            // (see below), so a partial set missing the file that failed
            // (and everything after it) can't stand in for "every file
            // combined" -- bail before evaluating anything, unlike the
            // per-file-independent paths this issue actually fixes.
            return Ok(code);
        }

        // #1493 review: this branch was missed by the original fix --
        // every other output-producing branch resolves `Auto` per-source,
        // but `--eval-all` combines every source into one evaluation the
        // same way `--slurp` does, so it gets the identical "uniform
        // format across every source, falling back to Yaml if they
        // disagree" treatment `--slurp`'s own fix already established
        // (see that branch's own comment for the real-yq-mismatch
        // rationale on the mixed-format case).
        let mut source_formats = input_sources
            .iter()
            .map(|(_, format, ..)| output_basis_format(&args, &input_files, *format));
        let uniform_format = match source_formats.next() {
            Some(first) if source_formats.all(|f| f == first) => first,
            _ => InputFormat::Yaml,
        };
        let output_config = output_config.for_source(&args, uniform_format);

        // #2427: the document *list*, not a slurped array. Real `ea` is the
        // ordinary evaluator with the initial context set to every document
        // of every file, each one flagged `EvaluateTogether`
        // (`pkg/yqlib/utils.go:85`) -- so `.name`, `keys`, `length` and
        // `del(.name)` all apply per document, while `[.]` collects across
        // the whole list. Each entry carries its own `(file, document)`
        // origin, which is what `file_index`/`document_index` read back.
        // A run that reached here from the per-document gate (#4380) has already
        // evaluated the list and failed; it hands the results over rather than
        // evaluating, and reporting, a second time.
        // #8212: the documents a lone key rename was evaluated over, kept to find the keys it renamed.
        let is_key_rename = matches!(
            strip_parens(&program.expr),
            Expr::MetaAssign {
                slot: MetaSlot::KeyName,
                ..
            }
        );
        let mut renamed_docs = None;
        let results = match eval_all_results.take() {
            Some(results) => results,
            None => {
                let presented_sources = ea_presentation::presented_sources(
                    eval_all_presents(&args, &input_files),
                    false,
                    &input_sources,
                );
                let (all_docs, presented_indexes, alias_tables) = eval_all_documents_keeping(
                    &input_sources,
                    args.document,
                    &presented_sources,
                    true,
                )?;
                eval_all_document_count = Some(all_docs.len());
                let _positions = source_positions::enter(&program.expr, &input_sources);
                let _names = eval_all_names_scope();
                let _shared_nodes = eval_all_shared_nodes_scope(&program.expr, &input_sources);
                let _unshared = unshared_document_scope(&program.expr, || {
                    sources_share_no_node(&input_sources)
                });
                ea_presented =
                    ea_presentation::enter(&input_sources, presented_indexes, &all_docs, false);
                let (query_result, origins) = eval_documents_together_noting_origins(
                    &program.expr,
                    &all_docs,
                    eval_all_origins,
                    ea_presented.as_mut(),
                    alias_tables,
                );
                let results = query_result_to_owned_values(query_result, &mut sink);
                eval_all_result_origins = origins;
                if is_key_rename {
                    renamed_docs = Some(all_docs);
                }
                results
            }
        };

        // #4380: a merge of the documents (`. as $x ireduce ({}; . * $x)`) keeps what each document
        // says about its nodes; the replay is used when it gives the value the evaluator gave.
        let merged_tree = (results.len() == 1 && args.document.is_none() && !args.null_input)
            .then_some(())
            .filter(|()| reshape_presentation::merge_idiom(&program.expr))
            .and_then(|()| eval_all_documents_with_trees(&input_sources))
            .and_then(|docs| reshape_presentation::trace_eval_all_merge(&program.expr, &docs))
            .filter(|(value, _)| *value == results[0])
            // The comments only: a merge keeps the left node's style and takes the right's in places that
            // are not modelled here, and the printer without a tree was block style throughout.
            .map(|(value, tree)| {
                strip_presentation_style(
                    &value,
                    &reshape_presentation::without_flow_collection_comments(tree),
                )
            });
        // #8212: a lone key rename marks the new string keys of each document's result, so a key
        // that reads as another type is quoted as yq quotes it (`"123": 2`).
        // The documents carry no tags, so a source that may tag a key (`!foo 7: 3`, which yq keeps
        // bare) marks nothing.
        let rename_trees = (is_key_rename
            && merged_tree.is_none()
            && !input_sources.iter().any(|source| source.0.contains(&b'!')))
        .then(|| {
            reshape_presentation::eval_all_rename_trees(
                &program.expr,
                || {
                    let docs = match renamed_docs.take() {
                        Some(docs) => docs,
                        None => eval_all_documents(&input_sources, args.document).ok()?,
                    };
                    Some(docs.into_iter().map(|(doc, ..)| doc).collect())
                },
                &results,
            )
        })
        .flatten();
        // #8506: yq prints `---` between two results when the document they come from changes, not
        // between any two results. An owned result does not say which document it came from, so a
        // run over at most one document, where no result can change it, prints none (`.a | .[] | . + 1`
        // over `a: [1, 2]` is `2` / `3`). Over several documents the separator stays between every pair
        // of results.
        let several_documents = results.len() > 1
            && !has_split_doc
            // Both routes to here count the documents they read; none counted keeps the separator.
            && eval_all_document_count.is_none_or(|count| count > 1);
        let eval_all_render = EvalAllRender {
            origins: eval_all_result_origins
                .as_deref()
                .filter(|origins| origins.len() == results.len()),
            merged_tree: merged_tree.as_ref(),
            rename_trees: rename_trees.as_deref(),
            presented: ea_presented
                .as_ref()
                .map(|presented| (presented, &input_sources[..])),
            output_config: &output_config,
            has_split_doc,
            several_documents,
            strip_style: args.pretty_print,
        };
        let eval_all_outcome = match split_expr.as_ref() {
            Some(split_expr) => EvalAllRenderOutcome {
                any_truthy: split_eval_all_results(
                    &results,
                    &eval_all_render,
                    split_expr,
                    SplitFiles::new(split_exp_format, split_encoder.clone()),
                    results_have_no_document,
                    &mut sink,
                )?,
                emitted_string: false,
            },
            None => render_eval_all_results(&mut writer, &results, &eval_all_render)?,
        };
        any_truthy |= eval_all_outcome.any_truthy;
        // #7042: `-i` with `--eval-all` writes the results of the one evaluation to the first file and
        // leaves the others as they are, as yq does. A halt or a reported error keeps the file as it
        // was (#1615), as does an `-e` run that found no match (#8171), and so does a YAML file with a
        // complex mapping key (#3463) that would be written back without it.
        if args.inplace && !args.null_input {
            let Some(first) = input_files.first() else {
                anyhow::bail!("--inplace requires at least one file argument");
            };
            let mut output = writer.take_buffered()?;
            if sink.halted().is_none()
                && sink.report_count() == reports_before_eval_all
                && !found_no_match(args.exit_status, any_truthy)
            {
                let format = resolve_run_input_format(args.input_format, &input_files);
                if format != InputFormat::Json {
                    let mut original = std::fs::read(first)
                        .with_context(|| format!("failed to read file: {first}"))?;
                    let bom_len = front_matter::leading_bom_len(&original);
                    original.drain(..bom_len);
                    let after_bom = bom_len > 0;
                    if !after_bom && HEADER_PREPROCESS.load(std::sync::atomic::Ordering::Relaxed) {
                        if let Some(glued) =
                            succinctly::yaml::glue_after_leading_marker_text(&original)
                        {
                            original = glued;
                        }
                    }
                    // #8177: two first files the walk would refuse, where yq writes the run's
                    // results into them: an empty YAML one, and a transcoded one (TOML, XML, ...,
                    // which reads as `Yaml` here too), whose text is not YAML and holds no complex
                    // key. A transcoded file that is empty or has no document, or that may hold a
                    // comment `--eval-all` would drop (#4380), keeps the walk.
                    let skip_walk = match transcoded_input() {
                        Some(input) => {
                            !original.is_empty()
                                && !may_hold_comment(input, &original)
                                && input_sources
                                    .first()
                                    .is_some_and(|source| source.4 == 0 && !source.0.is_empty())
                        }
                        None => original.is_empty() && format == InputFormat::Yaml,
                    };
                    if !skip_walk {
                        refuse_yaml_complex_keys_for_inplace(&original, first, after_bom)?;
                    }
                }
                // #8172: a first file holding no document `--doc` selects keeps its bytes.
                let first_holds_selected_doc = args.document.is_none()
                    || match input_sources.first() {
                        Some(source) if source.4 == 0 => {
                            !eval_all_documents(std::slice::from_ref(source), args.document)?
                                .is_empty()
                        }
                        _ => false,
                    };
                if first_holds_selected_doc {
                    if check_inplace_yaml_readback
                        && eval_all_outcome.emitted_string
                        && !output.is_empty()
                        && YamlIndex::build_yq(&output).is_err()
                    {
                        let _wrap_guard = WrapScalarsGuard::enable();
                        let mut rewritten = Vec::new();
                        render_eval_all_results(&mut rewritten, &results, &eval_all_render)?;
                        if let Err(err) = YamlIndex::build_yq(&rewritten) {
                            anyhow::bail!(
                                "cannot write in-place output to {first}: rendered YAML does not read back even with --unwrapScalar=false ({err})"
                            );
                        }
                        output = rewritten;
                    }
                    std::fs::write(first, &output)
                        .with_context(|| format!("failed to write to file: {first}"))?;
                }
            }
        }
    } else if let Some(split_expr) = split_expr.as_ref() {
        // Handle --split-exp: write each result to its own file (named by
        // evaluating `split_expr` against it, with `$index` bound to its
        // zero-based output index) instead of stdout. `--front-matter` is
        // rejected in combination above, so no extraction step is needed
        // here; the input-gathering below otherwise mirrors the standard
        // path at the bottom of this function.
        let mut output_index: i64 = 0;
        let mut written_split_files = SplitFiles::new(split_exp_format, split_encoder.clone());

        if args.null_input {
            let unshared = unshared_document_scope(&program.expr, || true);
            let results = evaluate_input(&OwnedValue::Null, &program.expr, &mut sink)?;
            drop(unshared);
            // Snapshotted before the loop: if the *main* filter already
            // halted after producing several values (e.g. `1,2,3,halt`),
            // `results` is the full legitimate pre-halt prefix and every
            // element still owes its file — `sink.halted()` must not be
            // misread as "this iteration halted" until a *new* halt (from
            // this batch's own split-filename evaluation) actually occurs
            // (#791, mirrors `write_split_result`'s own `halted_before`).
            let halted_before_batch = sink.halted().is_some();
            // No source to match against `--null-input` (#1493): real yq's
            // own `-o=auto` here still defaults to Yaml (confirmed live),
            // matching `Self::for_source`'s own "nothing to match" arm.
            let null_input_output_config = output_config.for_source(&args, InputFormat::Yaml);
            for (at, result) in results.iter().enumerate() {
                any_truthy |= !jq::yq_owned_no_match(result); // patchcov: coverage tolerate-line reason="unreachable: run_yq_inner clears args.null_input before this branch (#7052: -n runs as an empty stdin), so this --null-input route has no caller"

                // #7053: the results of a null input are one document's.
                write_split_result(
                    result,
                    &CommentTree::empty(),
                    split_expr,
                    SplitPosition {
                        output_index,
                        origin: None,
                        first_in_doc: at == 0,
                        node: SplitNode::default(), // patchcov: coverage tolerate-line reason="unreachable: null_input handled above"
                    },
                    &null_input_output_config,
                    &mut written_split_files,
                    &mut sink,
                )?;
                output_index += 1;
                // #7036: see the `'files` loop below.
                if written_split_files.run_ended {
                    break;
                }
                // halt/halt_error (#791) outranks writing any further split
                // files, but only once introduced during this batch.
                if !halted_before_batch && sink.halted().is_some() {
                    break;
                }
            }
        } else {
            // `--front-matter` is rejected in combination above, so every
            // gathered body is `None` here.
            let (input_sources, validate_exit_code) = match eval_all_pregathered.take() {
                Some(gathered) => gathered,
                None => gather_input_sources(
                    &input_files,
                    args.input_format,
                    args.front_matter,
                    args.validate,
                    args.output_format,
                    args.eval_all,
                    !args.eval_all,
                )?,
            };
            // #1564: unlike --eval-all/--slurp, each file's split output is
            // already written independently of the others (the loop below)
            // -- process whatever passed and report the failure once done,
            // instead of losing every earlier file's already-valid output.
            deferred_validate_exit_code = validate_exit_code;

            let mut global_doc_index: usize = 0;
            'files: for (bytes, format, _, after_bom, file_index) in &input_sources {
                enter_gathered_front_matter(*file_index);
                // #2839: see the `'m2_files` loop.
                if stream_tail_error_pending() {
                    break;
                }
                // #2427: `file_index` is a per-file constant on this path -- each
                // file is evaluated independently, so there is no combined
                // array whose top-level index could stand in for it. Real yq
                // stamps the number on every node as it decodes the file
                // (`pkg/yqlib/utils.go:60-89`); this scope is succinctly's
                // equivalent, and `yq 'file_index' f1 f2` prints `0` then `1`
                // on both binaries because of it.
                let _file_index_scope = file_index_scope_for(*file_index);
                // Record every result's `(document, file, detached)` origin on the per-file
                // `--split-exp` route (#9399, #9474), preserving real document indices even when
                // earlier documents yield no results. Not under `--doc`, whose document prints as
                // if it were the only one.
                let dom_origins =
                    if args.document.is_none() && !has_split_doc && !results_have_no_document {
                        Some(if input_document_results {
                            DomOriginsScope::enter_local(*file_index)
                        } else {
                            DomOriginsScope::enter_all(*file_index)
                        })
                    } else {
                        None
                    };

                // Yaml/Auto and Json both go through the same cursor-native
                // evaluator now (#1398) -- JSON is a YAML subset, and
                // routing it through `YamlIndex`/`mark_json_sourced` here
                // (rather than `parse_input`'s eager `OwnedValue`
                // materialization) is what keeps duplicate-key handling
                // consistent regardless of which format the same logical
                // document arrived as. `--slurp`/`--eval-all`/`--inplace`'s
                // DOM fallback still use the old `parse_input`/
                // `evaluate_input` pair for both formats -- a separate,
                // already-tracked issue (#1343), not touched here.
                let doc_filter = args.document.map(|target| (target, global_doc_index));
                // Per-file `OutputConfig` (#978/#1398's `json_sourced_floats`,
                // #1493's `Auto` resolution) -- both need this specific
                // source's own `InputFormat`, not the invocation-wide
                // default, since `--input-format auto` can mix JSON and
                // YAML sources in one run.
                let file_output_config = output_config
                    .for_source(&args, output_basis_format(&args, &input_files, *format));
                // Split-exp output files carry real comments when written
                // as YAML, same as the main output path (#710) -- resolved
                // per-file now, not the invocation-wide default (#1493).
                let need_comments = file_output_config.output_format == OutputFormat::Yaml
                    || split_for_enc
                    || split_reads_context(split_expr);
                let _json_out = JsonOutputModeGuard::enter(
                    file_output_config.output_format == OutputFormat::Json,
                );
                let evaluated = evaluate_yaml_direct_keeping(
                    bytes,
                    &program.expr,
                    doc_filter,
                    &mut sink,
                    DirectEvalOptions {
                        need_comments,
                        strip_style: args.pretty_print,
                        sort_keys: output_config.sort_keys,
                        mark_json_sourced: *format == InputFormat::Json,
                        stop_at_error: true,
                        after_bom: *after_bom,
                        controls_no_head: !glue_leading_marker_for(args.eval_all, *file_index),
                        print_to_bad_document: !args.eval_all,
                    },
                    Some(split_for_enc),
                );
                drop(_json_out);
                let (doc_results, num_docs, index, streamed, len) = match evaluated {
                    Ok(done) => done,
                    Err(error) => {
                        // #9173: the files before this one are written.
                        let file = input_files.get(*file_index).map(String::as_str);
                        defer_later_file_error(error, file, output_index > 0)?;
                        break 'files;
                    }
                };
                global_doc_index += num_docs;
                let doc_root = index.root(streamed.as_deref().unwrap_or(&bytes[..len]));
                let file_origins = dom_origins
                    .as_ref()
                    .map(|_| DomOriginsScope::take_documents())
                    .unwrap_or_default();
                let mut file_origins = file_origins.iter();
                // A filter whose every result is freshly built has no document or file (#9399).
                // Not under `--doc`, whose document prints as if it were the only one.
                let known_origin =
                    (args.document.is_none() && results_have_no_document).then_some(FRESH_RESULT);
                for (doc_node_id, results, node_ids) in doc_results {
                    let pristine = doc_root.at_node_id(doc_node_id);
                    let mut origins = file_origins
                        .next()
                        .flatten()
                        .filter(|origins| origins.len() == results.len());
                    // See the --null-input arm above: a halt already
                    // present when this document's batch starts
                    // means every element of `results` is a
                    // legitimate pre-halt prefix that still owes its
                    // file, so only a *new* halt (from this batch's
                    // own split-filename evaluation) should stop the
                    // loop early (#791).
                    let halted_before_batch = sink.halted().is_some();
                    for (at, (result, comments)) in results.iter().enumerate() {
                        any_truthy |= !jq::yq_owned_no_match(result);
                        let origin =
                            known_origin.or_else(|| origins.as_mut().and_then(Iterator::next));
                        let cursor = (node_ids.len() == results.len()
                            && !origin.is_some_and(|o| o.detached))
                        .then(|| node_ids[at])
                        .flatten()
                        .and_then(|id| doc_root.at_node_id(id))
                        .map(SplitCursor::Yaml);
                        write_split_result(
                            result,
                            comments,
                            split_expr,
                            SplitPosition {
                                output_index,
                                origin,
                                first_in_doc: at == 0 || has_split_doc,
                                node: SplitNode(cursor, pristine),
                            },
                            &file_output_config,
                            &mut written_split_files,
                            &mut sink,
                        )?;
                        output_index += 1;
                        // #7036: the result is encoded while it is written, so an error the encoder
                        // raises ends the run here as one the program raised does (#2810): yq opens
                        // the file, fails on it and writes no later one.
                        if written_split_files.run_ended {
                            break 'files;
                        }
                        // halt/halt_error (#791) outranks writing any
                        // further split files or evaluating any
                        // further documents/inputs/files.
                        if !halted_before_batch && sink.halted().is_some() {
                            break 'files;
                        }
                    }
                }
                if sink.halted().is_some() {
                    break 'files;
                }
                // #2810: yq stops writing at the first error, so a later file is not read.
                if sink.ends_run_since(0) {
                    break 'files;
                }
            }
            report_unreadable_file_after(&sink);
        }
    } else if args.null_input {
        // Handle --null-input. No source to resolve `Auto` against
        // (#1493): real yq's own `-o=auto` here still defaults to Yaml
        // (confirmed live), matching `Self::for_source`'s "nothing to
        // match" arm.
        let output_config = output_config.for_source(&args, InputFormat::Yaml);
        let mut split_doc_state = SplitDocState::new(has_split_doc);
        let unshared = unshared_document_scope(&program.expr, || true);
        let results = evaluate_input(&OwnedValue::Null, &program.expr, &mut sink)?;
        drop(unshared);
        // #5439: a `load` over a null input still prints what the file it read looked like.
        let null_tree = (results.len() == 1
            && matches!(results[0], OwnedValue::Array(_) | OwnedValue::Object(_))
            && reshape_presentation::needed(&program.expr))
        .then(|| {
            reshape_presentation::trace(&program.expr, &(OwnedValue::Null, CommentTree::empty()))
        })
        .flatten()
        .filter(|(traced, _)| *traced == results[0])
        // patchcov: coverage tolerate reason="unreachable: run_yq_inner clears args.null_input before this branch (#7052: -n runs as an empty stdin), so this --null-input route has no caller"
        .map(|(_, mut tree)| {
            // #8273: as `evaluate_yaml_cursor_core` holds a replayed tree's aliases.
            if holds_alias_mark(&tree) {
                enforce_anchor_soundness(&results[0], &mut tree, output_config.sort_keys);
            }
            tree
        });
        // patchcov: coverage end
        for result in results {
            let split_separator =
                split_doc_state.write_separator(&mut writer, &output_config, false)?;
            any_truthy |= !jq::yq_owned_no_match(&result); // patchcov: coverage tolerate-line reason="unreachable: run_yq_inner clears args.null_input before this branch (#7052: -n runs as an empty stdin), so this --null-input route has no caller"
            output_value(
                &mut writer,
                &result,
                null_tree.as_ref().unwrap_or(&CommentTree::empty()),
                &output_config,
                split_separator,
            )?;
        }
    } else if args.raw_input {
        // Handle --raw-input: read each line as a string instead of
        // parsing as YAML. Same "nothing to resolve `Auto` against" case
        // as `--null-input` above (#1493) -- a raw line is never
        // parsed/detected as YAML or JSON.
        let output_config = output_config.for_source(&args, InputFormat::Yaml);
        let input_content = if input_files.is_empty() {
            read_stdin_string()?
        } else {
            let mut content = String::new();
            for (file_index, file_path) in input_files.iter().enumerate() {
                let file_content = if is_stdin_file_argument(Path::new(file_path)) {
                    String::from_utf8(read_stdin_file_argument(file_index)?)
                        .context("failed to read from stdin")?
                } else {
                    std::fs::read_to_string(file_path)
                        .with_context(|| format!("failed to read file: {file_path}"))?
                };
                content.push_str(&file_content);
            }
            content
        };

        let mut split_doc_state = SplitDocState::new(has_split_doc);
        if args.slurp {
            // yq -R -s (jq semantics): the entire input (all files
            // concatenated) becomes a single string; no line splitting and
            // no array wrap.
            let slurped = OwnedValue::String(input_content.into());
            let results = evaluate_input(&slurped, &program.expr, &mut sink)?;
            for result in results {
                let split_separator =
                    split_doc_state.write_separator(&mut writer, &output_config, false)?;
                any_truthy |= !jq::yq_owned_no_match(&result);
                let tree = tree_with_tostring_styles(&result, args.pretty_print);
                output_value(&mut writer, &result, &tree, &output_config, split_separator)?;
            }
        } else {
            // Without --slurp, process each line independently
            for line in input_content.lines() {
                let input = OwnedValue::String(line.to_string().into());
                let results = evaluate_input(&input, &program.expr, &mut sink)?;
                for result in results {
                    let split_separator =
                        split_doc_state.write_separator(&mut writer, &output_config, false)?;
                    any_truthy |= !jq::yq_owned_no_match(&result);
                    let tree = tree_with_tostring_styles(&result, args.pretty_print);
                    output_value(&mut writer, &result, &tree, &output_config, split_separator)?;
                }
                // halt/halt_error (#791) outranks evaluating any further lines.
                if sink.halted().is_some() {
                    break;
                }
            }
        }
    } else if args.slurp {
        // Handle --slurp: collect all documents from all inputs into an array

        // Collect input sources. `--front-matter` (extract only here; process
        // mode is rejected above since a slurped array can't reattach a body
        // per input file) is applied before validation, since the raw
        // file bytes (e.g. Markdown) aren't valid standalone YAML.
        let (input_sources, validate_exit_code) = gather_input_sources(
            &input_files,
            args.input_format,
            args.front_matter,
            args.validate,
            args.output_format,
            args.eval_all,
            false,
        )?;
        if let Some(code) = validate_exit_code {
            // #1564: --slurp combines every source into one array (see
            // below), so a partial set can't stand in for "the slurped
            // array of every file" -- bail before evaluating anything,
            // unlike the per-file-independent paths this issue fixes.
            return Ok(code);
        }

        if can_slurp_fast_path {
            // M2 streaming fast path (#478): stream each source's document
            // cursor(s) directly into one combined YAML sequence, skipping
            // the OwnedValue DOM. `evaluate_input`'s JSON round-trip below
            // would otherwise re-collapse duplicate mapping keys even if the
            // initial conversion into it didn't (the array-builder step
            // has its own `IndexMap`-backed collapse).
            //
            // Two-phase: parse every source into an owned `(bytes, YamlIndex)`
            // pair first, so all sources stay alive together — `YamlCursor`
            // borrows both `text` and `index` with the same lifetime, so
            // cursors from different sources can't be collected into one
            // `Vec` unless their backing bytes/index all outlive that `Vec`.
            let mut parsed_sources: Vec<(Vec<u8>, YamlIndex<Vec<u64>>)> =
                Vec::with_capacity(input_sources.len());
            for (bytes, _format, _, after_bom, file_index) in input_sources {
                enter_gathered_front_matter(file_index);
                // #2276: no `mark_json_sourced()` call here anymore --
                // `can_slurp_fast_path` now requires `!any_input_is_json`
                // (see its own doc comment), so every source reaching this
                // branch is genuine YAML; `_format` is unused here for that
                // reason (still threaded through so the loop's tuple shape
                // matches `input_sources`'s own type unchanged).
                // No `suppress_header_doc_markers` here (#2795): a slurped
                // array streams its documents as elements, never as
                // documents, so no header is ever printed on this path.
                let mut index = build_yq_source(&bytes, after_bom)
                    .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
                index.render_merges_through_aliases_only(); // #4987, see the stdin site
                note_synthesized_empty(&mut index); // #5008
                parsed_sources.push((bytes, index));
            }

            let mut cursors = Vec::new();
            let mut global_doc_index: usize = 0;
            for (bytes, index) in &parsed_sources {
                let root = index.root(bytes);
                match root.value() {
                    YamlValue::Sequence(mut docs) => {
                        while let Some((cursor, rest)) = docs.uncons_cursor() {
                            let should_process = args
                                .document
                                .is_none_or(|target| global_doc_index == target);
                            if should_process {
                                cursors.push(cursor);
                            }
                            global_doc_index += 1;
                            docs = rest;
                        }
                    }
                    _ => {
                        // Defensive fallback only, matching the stdout/inplace
                        // M2 paths: the root cursor always reports the virtual
                        // document sequence, so real documents go through the
                        // Sequence arm above.
                        let should_process = args
                            .document
                            .is_none_or(|target| global_doc_index == target);
                        if should_process {
                            if let Some(doc_cursor) = root.first_child() {
                                cursors.push(doc_cursor);
                            }
                        }
                        global_doc_index += 1;
                    }
                }
            }

            if args.exit_status {
                // `--slurp '.'` always yields exactly one (array) result, and
                // a non-empty array is truthy regardless of its elements —
                // matching jq/yq `-e` semantics for arrays.
                any_truthy = true;
            }
            // Colorize-as-it-streams (#748, extended to `--slurp` by #809, to
            // `-o=json` by #1577, streamed by #808): `stream_yaml_sequence`/
            // `stream_json_sequence` are both generic over `core::fmt::Write`,
            // so each slots into `stream_maybe_colored` unmodified.
            let streamed_ok = if output_config.output_format == OutputFormat::Json {
                stream_or_report(
                    &mut writer,
                    output_config.use_color,
                    terminator_from_config(&output_config),
                    &mut sink,
                    ColorSyntax::Json,
                    |sink| {
                        json_ascii!(output_config.ascii_output, sink, |out| {
                            stream_json_sequence(
                                cursors.iter().copied(),
                                out,
                                0,
                                json_indent_spaces,
                                indent_unit,
                                sort_keys,
                            )
                        })
                    },
                )?
            } else {
                // No result ended here -- `write_terminator` below
                // writes directly, after the colored text (#1708).
                stream_or_report(
                    &mut writer,
                    output_config.use_color,
                    terminator_from_config(&output_config),
                    &mut sink,
                    ColorSyntax::Yaml,
                    |out| {
                        stream_yaml_sequence(
                            cursors.iter().copied(),
                            out,
                            0,
                            yaml_indent.width,
                            indent_unit,
                            sort_keys,
                        )
                    },
                )?
            };
            // #1701: this fast path streams straight to `&mut writer`
            // (like `stream_cursor!`'s own identity branch), so it needs
            // the same `Terminator`-based write instead of a hardcoded
            // `writeln!` -- confirmed live that `--slurp -0`
            // still emitted a bare newline here before this
            // fix, unlike the `stream_cursor!`-based fast paths this same
            // issue's title names. Skipped when the stream was cut short by a
            // decode failure (#1615) -- the diagnostic is already on stderr
            // and there is no complete result for a terminator to close.
            if streamed_ok {
                write_terminator(&mut writer, &output_config)?;
            }
        } else {
            // #1493: resolve `Auto` against the uniform format of every
            // source, if they all agree (confirmed live: an all-JSON slurp
            // renders JSON, an all-YAML slurp renders YAML). A genuinely
            // mixed-format slurp falls back to Yaml, the same "nothing
            // single to match" treatment as `--null-input` above -- real
            // yq's own mixed-format `-o=auto --slurp` renders each element
            // in its own source format, a much deeper per-element behavior
            // this fix doesn't attempt to replicate (pinned as a known gap
            // in the test suite).
            let mut source_formats = input_sources
                .iter()
                .map(|(_, format, ..)| output_basis_format(&args, &input_files, *format));
            let uniform_format = match source_formats.next() {
                Some(first) if source_formats.all(|f| f == first) => first,
                _ => InputFormat::Yaml,
            };
            let output_config = output_config.for_source(&args, uniform_format);

            let mut all_docs: Vec<OwnedValue> = Vec::new();

            // Parse all inputs and collect documents
            let mut global_doc_index: usize = 0;
            for (bytes, format, _, after_bom, file_index) in &input_sources {
                enter_gathered_front_matter(*file_index);
                // #2276: `parse_input_m2_parity`, not plain `parse_input` --
                // this is `--slurp`'s own DOM fallback, reached exactly
                // when its M2 fast path declines JSON-sourced input.
                let inputs = parse_input_m2_parity(bytes, *format, *after_bom)?;
                for input in inputs {
                    // Apply --doc filter if specified
                    if let Some(target_doc) = args.document {
                        if global_doc_index == target_doc {
                            all_docs.push(input);
                        }
                    } else {
                        all_docs.push(input);
                    }
                    global_doc_index += 1;
                }
            }

            // Create slurped array and evaluate
            let slurped = OwnedValue::array_from(all_docs);
            let results = evaluate_input(&slurped, &program.expr, &mut sink)?;
            let mut split_doc_state = SplitDocState::new(has_split_doc);
            for result in results {
                let split_separator =
                    split_doc_state.write_separator(&mut writer, &output_config, false)?;
                any_truthy |= !jq::yq_owned_no_match(&result);
                let tree = tree_with_tostring_styles(&result, args.pretty_print);
                output_value(&mut writer, &result, &tree, &output_config, split_separator)?;
            }
        }
    } else if args.inplace {
        // Handle --inplace: process the file and write back to it. Several files are the
        // stdout run, written to the first of them (#9042).
        if input_files.is_empty() {
            anyhow::bail!("--inplace requires at least one file argument");
        }
        // #4367: yq reads `-` as stdin, which has no file to write back to; it does not count as
        // one (`yq -i . -`: "write in place flag only applicable when giving an expression and
        // at least one file"). Refusing it also stops the result being written to a file named `-`.
        if input_files
            .iter()
            .any(|file| is_stdin_file_argument(Path::new(file)))
        {
            anyhow::bail!(
                "write in place flag only applicable when giving an expression and at least one file"
            );
        }

        let mut global_doc_index: usize = 0;
        let run_input_format = resolve_run_input_format(args.input_format, &input_files);
        // #8204: the documents after a failed one are still edited (#1615), but yq stops at
        // that first error, so it is the only one printed.
        sink.print_through_first_program_error();
        // #8252: nothing is written when the run fails, so the output waits here until it is
        // over. Under `-e` yq also writes nothing when no result is a match (#8171).
        let mut held_back: Option<(&Path, Vec<u8>)> = None;
        for (file_index, file_path) in input_files.iter().enumerate() {
            // #2427: `file_index` is a per-file constant on this path -- each
            // file is evaluated independently, so there is no combined
            // array whose top-level index could stand in for it. Real yq
            // stamps the number on every node as it decodes the file
            // (`pkg/yqlib/utils.go:60-89`); this scope is succinctly's
            // equivalent, and `yq 'file_index' f1 f2` prints `0` then `1`
            // on both binaries because of it.
            let path = Path::new(file_path);
            if is_drained_stdin_file_argument(path) {
                continue;
            }
            // #4394: the first file's extension decides for all of them.
            let resolved_format = run_input_format;
            let file_bytes = read_file(path, file_index)?;
            let raw_bom = front_matter::leading_bom_len(&file_bytes) > 0;
            let Some((raw_bytes, resolved_format, had_bom)) = read_input_noting_empty_document(
                file_bytes,
                resolved_format,
                &input_files,
                file_index,
                args.front_matter.is_some(),
                glue_leading_marker_for(args.eval_all, file_index),
            ) else {
                continue;
            };
            // #5721: entered once the file is read, which is when the run learns whether
            // its document is the synthesized empty one (that has no file to name).
            let _file_index_scope = file_index_scope_for(file_index);
            // #8172: where this file's documents start in `--doc`'s run-wide count.
            let first_doc_of_file = global_doc_index;
            let (input_bytes, format, front_matter_body) = apply_front_matter(
                raw_bytes,
                resolved_format,
                args.front_matter,
                file_path,
                raw_bom,
            )?;
            // #1616: `-i` rewrites the file with the substitution only when
            // its output is JSON.
            let input_bytes = substitute_json_utf8(input_bytes, format, args.output_format);
            if let Some(code) =
                yaml_validate_guard(&input_bytes, format, args.validate, Some(file_path))
            {
                return Ok(code);
            }

            // #3463: a YAML-sourced file with a complex mapping key would be
            // written back with that key spelled `""`. Refused before either
            // route runs, so the file stays byte-identical.
            if format != InputFormat::Json {
                refuse_yaml_complex_keys_for_inplace(&input_bytes, file_path, had_bom)?;
            }

            // #1615: a decode failure must leave the file byte-identical, the
            // way the *materializing* `--inplace` path already does (`-i '.a =
            // 5'` on an undecodable scalar raises and does not touch the file)
            // and the way real yq does on every filter. The streamed path
            // reports through `sink` and keeps going, so it would otherwise
            // reach the `fs::write` below and commit a truncated buffer --
            // strictly worse than the silent `b: ""` this whole change
            // replaces, because it destroys the user's own data. Compared
            // rather than a bool so *any* diagnostic raised while building
            // this file's buffer protects it, not only the streamed ones.
            let reports_before_file = sink.report_count();
            // Reset per file, not just per run: `--inplace` keeps editing the
            // remaining files after one fails, so a flag left set by an
            // earlier file would break the *next* file's document loop on its
            // first iteration -- committing a buffer holding only that file's
            // first document and silently dropping the rest. (The stdout paths
            // need no such reset: their truncation break leaves the whole run
            // via `break 'm2_files`, and the stdin branch has no file loop at
            // all.)
            stream_truncated.set(false);
            stream_emitted_string.set(false);

            // `--inplace` never writes ANSI to disk (#809): shadow
            // `output_config` for the rest of this file's write so the DOM
            // branch below sees `use_color: false` regardless of `-C` (the
            // fast-path branch instead passes `false` explicitly as
            // `stream_cursor!`'s `$use_color` argument — a bare
            // `output_config.use_color` reference inside that macro would
            // resolve against the *original*, unshadowed binding, since
            // `output_config` already existed when the macro was defined).
            // Forcing color off here also closes a live bug: compact mode
            // (`-I0`) already took the fast path unconditionally (the
            // `compact ||` gate short-circuits before color is checked),
            // and nothing forced color off on that path, so
            // `-C -I0 --inplace` wrote raw ANSI bytes straight into the
            // file. Also resolves `Auto` against this file's own format
            // (#1493) -- the fast paths above require `output_format ==
            // Json`/`== Yaml` exactly, so `Auto` always reaches this slow
            // DOM branch regardless, same pre-existing scope limit as
            // `--slurp`'s fast path.
            let mut output_config =
                output_config.for_source(&args, output_basis_format(&args, &input_files, format));
            output_config.use_color = false;

            // halt/halt_error (#791): tracks whether any *real* evaluated
            // content (not a speculatively pre-written `---` separator or
            // front-matter fence) made it into `output_buffer`, so the
            // write-back guard below can tell "this file was never really
            // considered" apart from "the buffer merely has some bytes in
            // it" — see the guard's own comment for why that distinction
            // matters.
            let (
                mut output_buffer,
                any_real_output,
                // Whether a top-level string result was emitted (#8520).
                emitted_string,
                dom_doc_results,
            ) = if can_inplace_fast_path {
                let mut output_buffer = Vec::new();
                // M2 streaming fast path (#478): stream cursor results
                // directly into this file's buffer, skipping the OwnedValue
                // DOM (and its IndexMap, which cannot represent duplicate
                // mapping keys) the same way the stdout M2 path above does.
                //
                // #2276: no `mark_json_sourced()` call here anymore --
                // `can_inplace_fast_path` now requires `!any_input_is_json`
                // (see its own doc comment), so `format` is never `Json`
                // for any file reaching this branch.
                let mut index = build_yq_source_with_controls(
                    &input_bytes,
                    had_bom,
                    !glue_leading_marker_for(args.eval_all, file_index),
                )
                .map_err(|e| anyhow::anyhow!("YAML parse error in {file_path}: {e}"))?;
                index.render_merges_through_aliases_only(); // #4987, see the stdin site
                note_synthesized_empty(&mut index); // #5008
                let root = index.root(&input_bytes);

                {
                    let mut buf_writer = BufWriter::new(&mut output_buffer);
                    // `---` separators start fresh per file, unlike the
                    // stdout path where they persist across all input files.
                    let mut yaml_doc_streamed = false;

                    match root.value() {
                        YamlValue::Sequence(mut docs) => {
                            while let Some((cursor, rest)) = docs.uncons_cursor() {
                                let should_process = args
                                    .document
                                    .is_none_or(|target| global_doc_index == target);
                                // Counted before the breaks below, so a halted document is this
                                // file's for the `--doc` check at the write-back (#8172).
                                global_doc_index += 1;
                                if should_process {
                                    stream_cursor!(
                                        cursor,
                                        &mut buf_writer,
                                        can_inplace_yaml_fast_path,
                                        &mut yaml_doc_streamed,
                                        false,
                                        output_config
                                    );
                                    // halt/halt_error (#791): matches the DOM
                                    // `--inplace` branch below — stop
                                    // streaming further documents into this
                                    // file, but still let the shared
                                    // write-back logic after this `if`/`else` run, so
                                    // the prefix already streamed is still
                                    // committed to disk.
                                    if sink.halted().is_some() {
                                        break;
                                    }
                                    // #1615: same reasoning as the halt break
                                    // above. Once a document has been cut off
                                    // mid-value there is no newline to close
                                    // it, so continuing would weld the next
                                    // document's `---` onto the truncated
                                    // line. The buffer is discarded by the
                                    // write-back guard either way; stopping
                                    // keeps it from growing a fabricated
                                    // value first.
                                    if stream_truncated.get() {
                                        break;
                                    }
                                }
                                docs = rest;
                            }
                        }
                        _ => {
                            // Single document case. See the stdout M2 path's
                            // identical fallback above: the root cursor
                            // always reports the virtual document sequence,
                            // so real documents go through the Sequence arm.
                            let should_process = args
                                .document
                                .is_none_or(|target| global_doc_index == target);
                            if should_process {
                                if is_identity {
                                    // #1615: a bare `map_err(|_| "Write
                                    // error")` here would collapse a `Decode`
                                    // into exactly the message-less error
                                    // `StreamFailure` exists to escape -- and
                                    // would leave `sink` unmarked, so the
                                    // write-back guard above would still
                                    // commit the truncated buffer.
                                    let streamed = if can_inplace_yaml_fast_path {
                                        root.stream_yaml_document(
                                            &mut FmtWriter(&mut buf_writer),
                                            yaml_indent,
                                            sort_keys,
                                        )
                                    } else {
                                        json_ascii!(
                                            output_config.ascii_output,
                                            &mut FmtWriter(&mut buf_writer),
                                            |out| root.stream_json_document(
                                                out,
                                                json_indent,
                                                sort_keys
                                            )
                                        )
                                    };
                                    match streamed {
                                        Ok(()) => {}
                                        Err(StreamFailure::Decode(e)) => {
                                            report_stream_decode_failure(&mut sink, &e);
                                        }
                                        Err(StreamFailure::Fmt) => {
                                            anyhow::bail!("Write error")
                                        }
                                    }
                                    write_terminator(&mut buf_writer, &output_config)?;
                                    // patchcov: coverage tolerate reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (documented above, verified in d4c03a6ca); only the formatting changed when `is_falsy()` dropped its `JsonConvention` parameter (#3222)"
                                    if args.exit_status {
                                        any_truthy |=
                                            root.first_child().is_some_and(|c| !c.is_falsy());
                                    }
                                    // patchcov: coverage end
                                } else if let Some(doc_cursor) = root.first_child() {
                                    stream_cursor!(
                                        doc_cursor,
                                        &mut buf_writer,
                                        can_inplace_yaml_fast_path,
                                        &mut yaml_doc_streamed,
                                        false,
                                        output_config
                                    );
                                }
                            }
                            global_doc_index += 1;
                        }
                    }
                    buf_writer.flush()?;
                }
                // This branch never pre-writes speculative separator/fence
                // bytes (front matter forces the DOM branch below, and its
                // own `---` separators are only emitted after a document has
                // actually streamed real content), so the buffer's emptiness
                // already reflects whether any real output happened.
                let any_real_output = !output_buffer.is_empty();
                (
                    output_buffer,
                    any_real_output,
                    stream_emitted_string.get(),
                    None,
                )
            } else {
                // Two routes to the same `Vec<Vec<ResultWithComments>>`,
                // picked by the file's *resolved* format (#1349).
                //
                // A YAML-sourced file goes through
                // `evaluate_yaml_direct_filtered`, the cursor-native
                // evaluator the stdout path has always used, so `--inplace`
                // finally preserves what every other route does: comments,
                // flow style, anchor marks, and #711's alias value sync.
                // Before this, `-i '.a = 99'` on `a: &x 1\nb: *x` wrote
                // `b: 1` where the identical query on stdout wrote `b: *x` --
                // the same filter silently producing a different *value*
                // depending on whether it edited the file or printed it.
                //
                // JSON-sourced files deliberately stay on the materializing
                // `parse_input_m2_parity` route. `evaluate_yaml_direct_filtered`
                // builds a `YamlIndex`, which accepts `[1,]` as a YAML flow
                // sequence, so rerouting them would reopen exactly the hole
                // #2276 closed (see
                // `test_yq_inplace_fast_path_rejects_trailing_comma_leaves_file_untouched_2276`).
                // JSON carries no comments, anchors or block style, so it
                // gives up nothing by staying put.
                let (doc_results, is_multi_doc) = if format == InputFormat::Json {
                    // #2276: `parse_input_m2_parity`, not plain `parse_input`
                    // -- this is `--inplace`'s own DOM fallback, reached
                    // exactly when its M2 fast path declines JSON-sourced
                    // input.
                    let inputs = parse_input_m2_parity(&input_bytes, format, had_bom)?;
                    // Count matching docs for multi-doc separator logic
                    let matching_docs: usize = if let Some(target_doc) = args.document {
                        usize::from(
                            (global_doc_index..global_doc_index + inputs.len())
                                .contains(&target_doc),
                        )
                    } else {
                        inputs.len()
                    };
                    let mut collected = Vec::new();
                    for (local_idx, input) in inputs.iter().enumerate() {
                        let current_doc_index = global_doc_index + local_idx;
                        // Apply --doc filter if specified
                        if let Some(target_doc) = args.document {
                            if current_doc_index != target_doc {
                                continue;
                            }
                        }
                        // JSON has no alias.
                        let _unshared = unshared_document_scope(&program.expr, || true);
                        let results = evaluate_input(input, &program.expr, &mut sink)?;
                        // A JSON-sourced result has no presentation to carry:
                        // the empty tree is exactly what `output_value`
                        // received here before #1349.
                        collected.push(
                            results
                                .into_iter()
                                .map(|v| (v, CommentTree::empty()))
                                .collect::<Vec<ResultWithComments>>(),
                        );
                        // halt/halt_error (#791): evaluate no further
                        // documents in this file. `evaluate_yaml_direct_filtered`
                        // makes the same check internally for the YAML arm.
                        if sink.halted().is_some() {
                            break;
                        }
                    }
                    global_doc_index += inputs.len();
                    (collected, matching_docs > 1)
                } else {
                    // #1749's colliding-key guard. Since #2519 the
                    // cursor-native evaluator raises on a complex-key
                    // collision itself wherever it materializes the
                    // mapping; this walk covers the filters that merge the
                    // keys *before* any display-keyed map exists
                    // (`to_entries | from_entries`) -- see the function's
                    // own doc comment.
                    //
                    // Keys only, no values: the cursor-native route
                    // materializes each result itself and raises any
                    // value-level decode error on its own, so this walk has
                    // nothing to add there. An earlier cut reused
                    // `parse_input_m2_parity` for this instead and paid a
                    // second full materialization of the document for it --
                    // 2.1x slower and 2.9x peak RSS on a 5 MB file.
                    validate_yaml_display_keys(&input_bytes, had_bom)?;

                    let _json_out = JsonOutputModeGuard::enter(
                        output_config.output_format == OutputFormat::Json,
                    );
                    let (collected, num_docs) = evaluate_yaml_direct_filtered(
                        &input_bytes,
                        &program.expr,
                        // `doc_filter`'s `(target, global_offset)` is exactly
                        // the `--doc` arithmetic the JSON arm above does by
                        // hand.
                        args.document.map(|target| (target, global_doc_index)),
                        &mut sink,
                        DirectEvalOptions {
                            need_comments: output_config.output_format == OutputFormat::Yaml,
                            strip_style: args.pretty_print,
                            sort_keys: output_config.sort_keys,
                            mark_json_sourced: false,
                            stop_at_error: false,
                            after_bom: had_bom,
                            controls_no_head: !glue_leading_marker_for(args.eval_all, file_index),
                            print_to_bad_document: false,
                        },
                    )?;
                    global_doc_index += num_docs;
                    // Documents that produced no results are dropped by
                    // `evaluate_yaml_direct_filtered`, so this counts
                    // documents that will actually emit -- the same measure
                    // the stdout DOM path uses for its own separators.
                    let is_multi_doc = collected.len() > 1;
                    (collected, is_multi_doc)
                };

                // `--front-matter=process`: the opening `---` is part of the text read, and the
                // closing line + body are appended after the readback check below (#6910, #8520).
                let outcome = render_inplace_doc_results(
                    &doc_results,
                    &InplaceDocRender {
                        is_multi_doc,
                        has_split_doc,
                        has_front_matter_body: front_matter_body.is_some(),
                        output_config: &output_config,
                        args_output_format_is_yaml: args.output_format == OutputFormat::Yaml,
                    },
                )?;
                any_truthy |= outcome.any_truthy;
                (
                    outcome.buffer,
                    outcome.any_real_output,
                    outcome.emitted_string,
                    Some((doc_results, is_multi_doc)),
                )
            };

            // #8172: a file holding no document `--doc` selects keeps its bytes.
            let holds_selected_doc = args
                .document
                .is_none_or(|target| (first_doc_of_file..global_doc_index).contains(&target));
            let will_hold_back = (any_real_output || sink.halted().is_none())
                && sink.report_count() == reports_before_file
                && holds_selected_doc;
            // #8520: ADR-0018 rule 4(a) — check the rendered YAML (front matter only under
            // `--front-matter=process`, before the closing fence and body are appended below) when
            // at least one top-level string was emitted under default `--unwrapScalar`. If it does
            // not read back, re-render as `--unwrapScalar=false` would and refuse to write if that
            // still fails.
            if check_inplace_yaml_readback
                && emitted_string
                && will_hold_back
                && !output_buffer.is_empty()
                && YamlIndex::build_yq(&output_buffer).is_err()
            {
                let _wrap_guard = WrapScalarsGuard::enable();
                let rewritten = match dom_doc_results {
                    Some((doc_results, is_multi_doc))
                        if format == InputFormat::Json
                            || !is_m2_streamable
                            || args.pretty_print =>
                    {
                        render_inplace_doc_results(
                            &doc_results,
                            &InplaceDocRender {
                                is_multi_doc,
                                has_split_doc,
                                has_front_matter_body: front_matter_body.is_some(),
                                output_config: &output_config,
                                args_output_format_is_yaml: true,
                            },
                        )?
                        .buffer
                    }
                    _ => {
                        // Pure YAML navigation (either the M2 fast path, or `--front-matter` /
                        // `-c` with a navigation filter): re-evaluate with `WRAP_SCALARS` enabled
                        // so navigated scalars keep their original YAML style (`"*e0"`, `|-`, ...),
                        // matching `--unwrapScalar=false`.
                        let mut re_sink = ErrorSink::default();
                        let (collected, _) = evaluate_yaml_direct_filtered(
                            &input_bytes,
                            &program.expr,
                            args.document.map(|target| (target, first_doc_of_file)),
                            &mut re_sink,
                            DirectEvalOptions {
                                need_comments: true,
                                strip_style: args.pretty_print,
                                sort_keys: output_config.sort_keys,
                                mark_json_sourced: false,
                                stop_at_error: false,
                                after_bom: had_bom,
                                controls_no_head: !glue_leading_marker_for(
                                    args.eval_all,
                                    file_index,
                                ),
                                print_to_bad_document: false,
                            },
                        )?;
                        if re_sink.hit() {
                            anyhow::bail!(
                                "cannot write in-place output to {file_path}: failed to re-render with --unwrapScalar=false"
                            );
                        }
                        let is_multi_doc = collected.len() > 1;
                        render_inplace_doc_results(
                            &collected,
                            &InplaceDocRender {
                                is_multi_doc,
                                has_split_doc,
                                has_front_matter_body: front_matter_body.is_some(),
                                output_config: &output_config,
                                args_output_format_is_yaml: true,
                            },
                        )?
                        .buffer
                    }
                };
                if let Err(err) = YamlIndex::build_yq(&rewritten) {
                    anyhow::bail!(
                        "cannot write in-place output to {file_path}: rendered YAML does not read back even with --unwrapScalar=false ({err})"
                    );
                }
                output_buffer = rewritten;
            }

            // An empty body is a front matter that nothing closes: the closing line is never empty.
            if let Some(body) = front_matter_body.as_ref().filter(|body| !body.is_empty()) {
                // The body starts with the closing line, written as the input had it (#6910).
                output_buffer.extend_from_slice(body);
            }

            // Write the output back to the file — unless a `halt`/
            // `halt_error` fired before this file produced any *real* output
            // at all. A halt aborts the whole process; this file was never
            // fully considered, so leaving its original content in place is
            // safer than truncating it to reflect an evaluation that never
            // really finished (#791) — `halt` used as an early-exit guard
            // clause is a natural way to trigger this under `-i`.
            //
            // Gated on `any_real_output`, not `output_buffer.is_empty()`:
            // the DOM branch above can pre-write a `--front-matter=process`
            // fence into `output_buffer` before evaluating the document that
            // follows it, so a halt with zero real output can still leave
            // the buffer non-empty. Checking emptiness directly would let
            // that speculative prefix defeat this guard and truncate the
            // file down to just the prefix. (The multi-doc `---` separator
            // is no longer speculative — it's written only after a document
            // has actually produced its first output, same as the M2 fast
            // path above.)
            //
            // Deliberately narrower than "output is empty": real yq (v4.53.3,
            // verified live) truncates a file to reflect a filter that
            // legitimately produces no output for it, e.g. `-i 'select(false)'`
            // or `-i 'del(.)'` both empty the file — so only a halt gets this
            // protection, not ordinary empty output. This is a deliberate,
            // tested product choice for `-i` specifically (see
            // `test_inplace_halt_before_any_output_does_not_truncate_file`
            // and its neighbors): unlike every other halt-propagation fix in
            // this codebase, "should halt-caused emptiness in one document
            // of a file still truncate the file because an earlier document
            // legitimately produced nothing" is not dictated by any jq
            // semantics `halt`/`halt_error` must uphold — mikefarah/yq (the
            // real-yq oracle used elsewhere in this codebase) does not even
            // parse `halt`/`if`/`then`/`end` the same way, so there is no
            // external contract to defer to here, only this project's own
            // considered choice to err toward preserving user data whenever
            // a halt is involved.
            // #1615 adds the `report_count` term; see `reports_before_file`.
            // #8172: a file holding no document `--doc` selects keeps its bytes.
            if will_hold_back {
                held_back = Some((path, output_buffer));
            }
        }
        // #8252: an error anywhere in the run, or `-e` finding no match, writes no file. A run
        // that stopped on an error before this point (a file that cannot be read or parsed, an
        // output it cannot encode) never gets here, so it writes none either.
        if !sink.hit() && !found_no_match(args.exit_status, any_truthy) {
            if let Some((file, bytes)) = held_back {
                write_in_place(file, &bytes)?;
            }
        }
    } else {
        // Standard path: evaluate inputs. Both YAML and JSON input go
        // through `evaluate_yaml_direct_filtered`'s cursor-native evaluator
        // (#1398) -- see its own doc comment for why.

        // Collect input sources with their bytes and formats. `--front-matter`
        // is applied before validation, since the raw file bytes (e.g.
        // Markdown) aren't valid standalone YAML; `process` mode's body is
        // carried alongside each source for reattachment in the output loop
        // below.
        let (input_sources, validate_exit_code) = match eval_all_pregathered.take() {
            Some(gathered) => gathered,
            None => gather_input_sources(
                &input_files,
                args.input_format,
                args.front_matter,
                args.validate,
                args.output_format,
                args.eval_all,
                !args.eval_all,
            )?,
        };
        // #1564: each file's results are collected/emitted independently
        // of the others (the two loops below) -- process whatever passed
        // and report the failure once done, instead of losing every
        // earlier file's already-valid output the way this path used to.
        deferred_validate_exit_code = validate_exit_code;

        // Process all inputs first to collect results, then determine multi-doc status
        // This avoids double-parsing YAML for document counting
        // Each entry in all_results is a Vec of document results from one file.
        // Each result carries its parallel CommentTree (issue #710); JSON
        // input has none, so it's paired with CommentTree::empty()
        // internally by `evaluate_yaml_direct_filtered`'s `need_comments`
        // gate below.
        let mut all_results: Vec<Vec<Vec<ResultWithComments>>> = Vec::new();
        // #2427: each file's documents' result origins, where they are read.
        let mut all_origins: Vec<FileOrigins> = Vec::new();
        // #8908: the files whose `--front-matter=process` body is not written, having failed.
        let mut failed_files: Vec<bool> = Vec::new();
        let mut global_doc_index: usize = 0;
        'collect: for (bytes, format, _, after_bom, file_index) in &input_sources {
            enter_gathered_front_matter(*file_index);
            // #2839: see the `'m2_files` loop.
            if stream_tail_error_pending() {
                break;
            }
            // #2427: `file_index` is a per-file constant on this path -- each
            // file is evaluated independently, so there is no combined
            // array whose top-level index could stand in for it. Real yq
            // stamps the number on every node as it decodes the file
            // (`pkg/yqlib/utils.go:60-89`); this scope is succinctly's
            // equivalent, and `yq 'file_index' f1 f2` prints `0` then `1`
            // on both binaries because of it.
            let _file_index_scope = file_index_scope_for(*file_index);
            let dom_origins = per_result_origin.then(|| DomOriginsScope::enter(*file_index));

            // Yaml/Auto and Json both go through the same cursor-native
            // evaluator now (#1398) -- see the matching comment on the
            // `--split-exp` loop above for why (JSON is a YAML subset;
            // routing it through `YamlIndex`/`mark_json_sourced` keeps
            // duplicate-key handling format-independent, unlike the old
            // `parse_input`/`evaluate_input` eager-`OwnedValue` path).
            let doc_filter = args.document.map(|target| (target, global_doc_index));
            let reports_before = sink.report_count();
            // JSON output never reads `CommentTree` (see
            // `output_value`'s JSON branch), so don't build one (#710) --
            // resolved per-source, not the invocation-wide default (#1493:
            // `Auto` must match this source's own format).
            let output_format = resolve_output_format(output_config.output_format, *format);
            let need_comments = output_format == OutputFormat::Yaml;
            let _json_out = JsonOutputModeGuard::enter(output_format == OutputFormat::Json);
            let evaluated = evaluate_yaml_direct_filtered(
                bytes,
                &program.expr,
                doc_filter,
                &mut sink,
                DirectEvalOptions {
                    need_comments,
                    strip_style: args.pretty_print,
                    sort_keys: output_config.sort_keys,
                    mark_json_sourced: *format == InputFormat::Json,
                    stop_at_error: true,
                    after_bom: *after_bom,
                    controls_no_head: !glue_leading_marker_for(args.eval_all, *file_index),
                    print_to_bad_document: !args.eval_all,
                },
            );
            let (doc_results, num_docs) = match evaluated {
                Ok(done) => done,
                Err(error) => {
                    // #9173: the files before this one still print.
                    let file = input_files.get(*file_index).map(String::as_str);
                    defer_later_file_error(error, file, !all_results.is_empty())?;
                    break 'collect;
                }
            };
            global_doc_index += num_docs;
            all_results.push(doc_results);
            failed_files.push(sink.report_count() > reports_before);
            all_origins.push(
                dom_origins
                    .as_ref()
                    .map(|_| DomOriginsScope::take_documents())
                    .unwrap_or_default(),
            );
            // halt/halt_error (#791) outranks evaluating any further
            // files — whatever was collected so far still prints below.
            if sink.halted().is_some() {
                break 'collect;
            }
            // #2810: real yq reads no further after an error the program raised; what the earlier
            // documents produced still prints.
            if sink.ends_run_since(0) {
                break 'collect;
            }
        }

        report_unreadable_file_after(&sink);

        // Count total documents from collected results (after filtering)
        let total_docs: usize = all_results.iter().map(std::vec::Vec::len).sum();
        let is_multi_doc = total_docs > 1;

        // Output all results with proper separators
        // For split_doc: add --- BETWEEN each result (not before first)
        // For regular multi-doc: add --- BETWEEN each YAML-resolved
        // document's results (not before the first -- `any_yaml_doc_output`
        // below, #1493 review: a pre-existing gap in this "standard"/slow
        // path specifically, only now reachable with `output_format ==
        // Yaml` for real, since any invocation that would have hit it
        // before either took the M2 fast path instead (which already
        // tracks this correctly, see `yaml_doc_streamed` in the fast-path
        // arm above) or -- for `-o=auto` specifically, pre-#1493 -- never
        // satisfied the `Yaml` check here at all).
        // For --front-matter=process: each file's own leading/closing ---
        // fences wrap its transformed front matter, followed by its
        // untouched body (carried alongside `input_sources`, gathered above).
        let mut split_doc_state = SplitDocState::new(has_split_doc);
        let mut any_yaml_doc_output = false;
        // A front matter that a closing line ends is printed with its body, and without origins.
        let any_body = input_sources
            .iter()
            .any(|(_, _, body, ..)| body.as_ref().is_some_and(|body| !body.is_empty()));
        for (file_idx, doc_results) in all_results.into_iter().enumerate() {
            // #2427: a file after the first printed result's separates every result, not only a
            // document's first.
            let every_result = results_are_input_documents && any_yaml_doc_output;
            let front_matter_body = input_sources
                .get(file_idx)
                .and_then(|(_, _, body, ..)| body.as_ref());
            let later = input_sources
                .get(file_idx)
                .is_some_and(|source| !glue_leading_marker_for(args.eval_all, source.4));
            NO_WRAPPED_EMPTY_LINE.with(|cell| cell.set(later));
            // Per-file `OutputConfig` (#978/#1398's `json_sourced_floats`,
            // #1493's `Auto` resolution) -- both need this specific
            // source's own `InputFormat`, not the invocation-wide default,
            // since `--input-format auto` can mix JSON and YAML sources in
            // one invocation.
            let source_format = input_sources
                .get(file_idx)
                .map_or(InputFormat::Yaml, |(_, format, ..)| *format);
            let file_output_config = output_config.for_source(
                &args,
                output_basis_format(&args, &input_files, source_format),
            );

            let file_origins = all_origins
                .get_mut(file_idx)
                .map(std::mem::take)
                .unwrap_or_default();
            let mut file_origins_iter = file_origins.iter();
            // #8908: yq writes the body after a filter's results, so not when the filter
            // failed (an `-o` encoder that refuses the front matter included) or selected
            // nothing.
            let body_follows = !failed_files.get(file_idx).copied().unwrap_or(false)
                && doc_results.iter().any(|results| !results.is_empty());
            for results in doc_results {
                // #2427: each result is separated by its own document and file, as yq's printer
                // separates it, where the route read them.
                let mut origins = file_origins_iter
                    .next()
                    .flatten()
                    .filter(|origins| origins.len() == results.len())
                    .filter(|_| {
                        per_result_origin
                            && file_output_config.output_format == OutputFormat::Yaml
                            && !output_config.no_doc
                            && !any_body
                    });
                // Add document separator in YAML mode for multi-doc,
                // between YAML-resolved documents only, not before the
                // first one (`any_yaml_doc_output`, see this loop's own
                // comment above) -- resolved per-file, not the
                // invocation-wide default (#1493). Tracked per *this
                // document's own resolved format*, not "any document at
                // all": a mixed-format run's JSON documents never
                // participate in the YAML `---` convention either way
                // (the condition already requires `== Yaml`), so they
                // must not count toward "has the first YAML document
                // already appeared" -- doing so made the separator
                // decision file-*order*-dependent (#1497 review): a
                // YAML document immediately after a JSON one would
                // wrongly get a leading separator, while the same YAML
                // document appearing first would not.
                let wants_doc_separator = origins.is_none()
                    && !has_split_doc
                    && file_output_config.output_format == OutputFormat::Yaml
                    && !output_config.no_doc
                    && is_multi_doc
                    // An empty body is a front matter nothing closes, so nothing else separates it.
                    && front_matter_body.is_none_or(Vec::is_empty)
                    && any_yaml_doc_output;
                // #1709 code review: deferred to `output_value` itself
                // under `-0`, same reason as the `--eval-all`/`--inplace`
                // arms above -- an eager write here can't yet know whether
                // this document's own first result will survive
                // `output_value`'s NUL check.
                let defer_to_nul_check = wants_doc_separator && file_output_config.nul_output;
                let first_has_marker = results
                    .first()
                    .is_some_and(|(result, comments)| prints_own_marker(result, comments));
                if wants_doc_separator && !file_output_config.nul_output && !first_has_marker {
                    writeln!(writer, "---")?;
                }
                if file_output_config.output_format == OutputFormat::Yaml && !defer_to_nul_check {
                    any_yaml_doc_output = true;
                }
                // Only the first result of this document gets a chance at
                // the deferred separator -- `defer_to_nul_check` alone is
                // constant across every result in `results`, so without
                // this, `output_value`'s own successful flush of result 1
                // would flip `any_yaml_doc_output` true in time for result
                // 2's own (unwanted) separator check to fire on it too.
                let mut first_result_in_doc = true;
                for (result, comments) in results {
                    let origin = origins.as_mut().and_then(Iterator::next);
                    let mut origin_separates =
                        origin.is_some_and(|origin| printed_origins.separates(origin));
                    let own_marker = prints_own_marker(&result, &comments);
                    if origin_separates && !file_output_config.nul_output && !own_marker {
                        writeln!(writer, "---")?;
                    }
                    // `split_doc` (#1709 code review) takes priority over
                    // the inter-document separator above when both apply --
                    // matches every other call site's own has_split_doc-
                    // first precedence.
                    let split_separator = split_doc_state.write_separator(
                        &mut writer,
                        &file_output_config,
                        own_marker,
                    )?;
                    any_truthy |= !jq::yq_result_no_match(
                        &result,
                        comments.meta(),
                        args.output_format == OutputFormat::Yaml,
                    );
                    // #2427: every result of a file after the first printed result's.
                    let next_in_document =
                        wants_doc_separator && every_result && !first_result_in_doc;
                    if next_in_document
                        && !defer_to_nul_check
                        && split_separator.is_none()
                        && !own_marker
                    {
                        writeln!(writer, "---")?;
                    }
                    let separator = if origin.is_some() {
                        (origin_separates && file_output_config.nul_output).then_some(
                            DocSeparatorArgs {
                                doc_streamed: &mut origin_separates,
                                no_doc: output_config.no_doc,
                                own_marker,
                            },
                        )
                    } else {
                        split_separator.or_else(|| {
                            (defer_to_nul_check && (first_result_in_doc || next_in_document))
                                .then_some(DocSeparatorArgs {
                                    doc_streamed: &mut any_yaml_doc_output,
                                    no_doc: output_config.no_doc,
                                    own_marker,
                                })
                        })
                    };
                    output_value(
                        &mut writer,
                        &result,
                        &comments,
                        &file_output_config,
                        separator,
                    )?;
                    if let Some(origin) = origin {
                        printed_origins.printed(origin);
                        any_yaml_doc_output = true;
                    }
                    first_result_in_doc = false;
                }
            }
            if let Some(body) = front_matter_body.filter(|body| body_follows && !body.is_empty()) {
                let line_ending = front_matter::body_line_ending(body);
                // The body starts with the closing line, written as the input had it (#6910).
                writer.write_all(body)?;
                if let Some(plan) = into_first_file.as_mut() {
                    plan.bodies_written
                        .extend(input_sources.get(file_idx).map(|source| source.4));
                }
                // A body with no trailing line break would otherwise run
                // straight into the next file's opening fence (or whatever
                // follows), corrupting the stream -- ensure one separates
                // them, matching this body's own line-ending convention. The
                // last file's own text is left as it was, as yq leaves it
                // (#6910).
                if file_idx + 1 < input_sources.len() && !body.ends_with(b"\n") {
                    writer.write_all(line_ending)?;
                }
            }
        }
    }

    writer.flush()?;

    // halt/halt_error (#791) outranks everything below — every branch above
    // stops evaluating further input as soon as it's requested, but still
    // finishes writing whatever output it already had buffered/collected.
    if let Some(code) = sink.halted() {
        drop_stream_tail_error();
        return Ok(code);
    }

    // #1564: a `--validate` failure on a later file, discovered up front
    // during gathering, outranks the normal success/hit/falsy
    // determination below -- but every earlier file that DID pass
    // validation was still processed/emitted above (see
    // `deferred_validate_exit_code`'s own comment). A halt during that
    // processing still wins, same precedence the M2-streaming path
    // already gives it (checked immediately above).
    if let Some(code) = deferred_validate_exit_code {
        return Ok(code);
    }

    Ok(run_exit_code(&sink, args.exit_status, any_truthy))
}

/// The exit code of a run that was not halted. An uncaught error outranks -e: the filter failed,
/// which is not the same as it succeeding with a falsy result (#355 vs #178). yq collapses both
/// to 1, but the diagnostic already went to stderr, so reporting "no matches found" on top of it
/// would be misleading.
fn run_exit_code(sink: &ErrorSink, exit_status: bool, any_truthy: bool) -> i32 {
    // yq stops at an error the program raises, so it never reads as far as the bad input (#8907).
    if sink.ends_run_since(0) {
        drop_stream_tail_error();
    }
    if sink.hit() {
        return DiagStyle::Yq.error_exit_code();
    }

    // yq compat: empty output and all-falsy output are the same failure,
    // reported on stderr with a fixed message and exit 1.
    // A pending bad input is the run's one complaint, and [`run_yq`] makes it.
    if !stream_tail_error_pending() && found_no_match(exit_status, any_truthy) {
        eprintln!("Error: no matches found");
        return exit_codes::FALSE_OR_NULL;
    }

    exit_codes::SUCCESS
}

/// Whether `-e` is on and nothing the run has printed so far is a match: the run then fails with
/// `no matches found`, and `-i` writes no file (#8171).
fn found_no_match(exit_status: bool, any_truthy: bool) -> bool {
    // #6923: under an `-o=<format>` encoder every result is text, so `-e` reads the value the
    // encoder was handed instead.
    exit_status && !jq::output_encoder_saw_truthy().unwrap_or(any_truthy)
}

/// Whether a streamed document value is a YAML string scalar (not a container, null, bool, or
/// number). Used on `-i` fast-path runs to skip `YamlIndex::build_yq` on non-string edits (#8520).
fn document_value_is_string<V: DocumentValue>(v: &V) -> bool {
    !v.is_object()
        && !v.is_array()
        && !v.is_null()
        && !v.is_bool()
        && !v.is_number()
        && v.is_string()
}

/// Whether a streamed [`GenericResult`] emits at least one top-level string result (#8520).
fn generic_result_has_top_level_string<V: DocumentValue>(result: &GenericResult<V>) -> bool {
    match result {
        GenericResult::One(v) => document_value_is_string(v),
        GenericResult::OneCursor(c) => document_value_is_string(&c.value()),
        GenericResult::Many(vs) => vs.iter().any(document_value_is_string),
        GenericResult::ManyCursor(cs) => cs.iter().any(|c| document_value_is_string(&c.value())),
        GenericResult::Owned(o) => matches!(o, OwnedValue::String(_)),
        GenericResult::ManyOwned(os) | GenericResult::Partial(os, _) => {
            os.iter().any(|o| matches!(o, OwnedValue::String(_)))
        }
        GenericResult::LazyKeys { .. }
        | GenericResult::LazyIndexRange(_)
        | GenericResult::LazySeq(_)
        | GenericResult::LazyObject(_)
        | GenericResult::None
        | GenericResult::Error(_)
        | GenericResult::Break(_)
        | GenericResult::Halt(_) => false,
    }
}

/// Parameters for [`render_eval_all_results`], shared by the initial render and the `-i`
/// `--unwrapScalar=false` fallback (#8520).
struct EvalAllRender<'a> {
    /// Each result's document and file, where the evaluation handed them over (#2427): yq's
    /// printer separates the results by them.
    origins: Option<&'a [jq::ResultOrigin]>,
    merged_tree: Option<&'a CommentTree>,
    rename_trees: Option<&'a [Option<CommentTree>]>,
    /// The presentation the results' handles name, and the sources they name it in (ADR-0030 P2,
    /// #5429).
    presented: Option<(&'a ea_presentation::EaPresentation, &'a [GatheredSource])>,
    output_config: &'a OutputConfig,
    has_split_doc: bool,
    several_documents: bool,
    strip_style: bool,
}

/// Outcome of [`render_eval_all_results`].
struct EvalAllRenderOutcome {
    any_truthy: bool,
    emitted_string: bool,
}

/// `--eval-all`'s one evaluation of every document, and each result's document and file when
/// `origins` asks for them (#2427).
fn eval_documents_together_noting_origins<'a>(
    expr: &Expr,
    documents: &[(OwnedValue, usize, usize, bool)],
    origins: bool,
    presentation: Option<&mut ea_presentation::EaPresentation>,
    alias_tables: EaAliasTables,
) -> (QueryResult<'a, Vec<u64>>, Option<Vec<jq::ResultOrigin>>) {
    let _ea_aliases =
        (!alias_tables.is_empty()).then(|| alias_identity::enter_eval_all_tables(alias_tables));
    // ADR-0030 P2 (#5429): under the presentation gate the reindexed documents are kept, since
    // the handles the results carry name their nodes.
    if let Some(presentation) = presentation {
        let mut nodes = Vec::new();
        let (result, origins, kept) = jq::eval_documents_together_presenting::<Vec<u64>, YqSemantics>(
            expr,
            documents,
            origins,
            Some(&mut nodes),
        );
        presentation.keep(kept, nodes);
        return (result, origins);
    }
    if origins {
        let (result, origins) =
            jq::eval_documents_together_with_origins::<Vec<u64>, YqSemantics>(expr, documents);
        (result, Some(origins))
    } else {
        (
            jq::eval_documents_together::<Vec<u64>, YqSemantics>(expr, documents),
            None,
        )
    }
}

/// The origin of a result yq builds with no document (#7019).
const FRESH_RESULT: jq::ResultOrigin = jq::ResultOrigin {
    document: 0,
    file: 0,
    detached: true,
};

/// Write each `--eval-all` result to the file `split_expr` names (#9399), returning whether any
/// was truthy.
fn split_eval_all_results(
    results: &[OwnedValue],
    render: &EvalAllRender<'_>,
    split_expr: &Expr,
    mut files: SplitFiles,
    no_document: bool,
    sink: &mut ErrorSink,
) -> Result<bool> {
    let mut any_truthy = false;
    // A halt the filter raised leaves the results before it, which are written; one a name
    // expression raises ends the run (#791).
    let halted_before = sink.halted().is_some();
    for (i, (result, output_index)) in results.iter().zip(0_i64..).enumerate() {
        any_truthy |= !jq::yq_owned_no_match(result);
        let (value, tree) = eval_all_result_tree(i, result, results.len(), render);
        let origin = match render.origins {
            Some(origins) => Some(origins[i]),
            None => no_document.then_some(FRESH_RESULT),
        };
        let node = render
            .presented
            .filter(|_| !origin.is_some_and(|o| o.detached))
            .and_then(|(p, s)| p.split_cursor(i, results.len(), s))
            .unwrap_or_default();
        write_split_result(
            &value,
            &tree,
            split_expr,
            SplitPosition {
                output_index,
                origin,
                first_in_doc: i == 0 || render.has_split_doc || render.several_documents,
                node,
            },
            render.output_config,
            &mut files,
            sink,
        )?;
        if files.run_ended || (!halted_before && sink.halted().is_some()) {
            break;
        }
    }
    Ok(any_truthy)
}

/// `--eval-all`'s result number `i` as it is printed: the value, and the comments, style and anchors
/// it keeps.
fn eval_all_result_tree<'a>(
    i: usize,
    result: &'a OwnedValue,
    total: usize,
    render: &EvalAllRender<'a>,
) -> (
    std::borrow::Cow<'a, OwnedValue>,
    std::borrow::Cow<'a, CommentTree>,
) {
    let renamed = render.rename_trees.and_then(|trees| trees.get(i)?.as_ref());
    if let Some(tree) = render.merged_tree.or(renamed) {
        return (
            std::borrow::Cow::Borrowed(result),
            std::borrow::Cow::Borrowed(tree),
        );
    }
    let from_node = render
        .presented
        .and_then(|(presented, sources)| presented.result_tree(i, result, total, sources));
    let (tree, result_node_root) = match from_node {
        Some((tree, is_root)) => (Some(tree), Some(is_root)),
        None => (
            render
                .presented
                .and_then(|(presented, sources)| presented.tree_of(result, sources)),
            None,
        ),
    };
    let (value, mut tree) = if let Some(mut tree) = tree {
        if !holds_alias_mark(&tree) && !holds_merge_record(&tree) {
            (std::borrow::Cow::Borrowed(result), tree)
        } else {
            let mut value = result.clone();
            enforce_anchor_soundness_printed(
                &mut value,
                &mut tree,
                render.output_config.sort_keys,
                None,
            );
            (std::borrow::Cow::Owned(value), tree)
        }
    } else {
        (std::borrow::Cow::Borrowed(result), CommentTree::empty())
    };
    if let Some(is_root) =
        result_node_root.filter(|_| !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst))
    {
        unwrap_bare_scalar_tree(&value, &mut tree, is_root);
    }
    if jq::tostring_style::carried_by(&value) {
        apply_tostring_styles(&value, None, &mut tree);
    }
    if render.strip_style {
        defer_held_line_comments(&value, &mut tree, true);
        tree = strip_presentation_style(&value, &tree);
    }
    (value, std::borrow::Cow::Owned(tree))
}

/// Render `--eval-all` results into `writer`, returning whether any result was truthy and whether
/// any top-level result was a string (#8520).
fn render_eval_all_results<W: Write>(
    writer: &mut W,
    results: &[OwnedValue],
    render: &EvalAllRender<'_>,
) -> Result<EvalAllRenderOutcome> {
    let mut split_doc_state = SplitDocState::new(render.has_split_doc);
    let mut any_truthy = false;
    let mut emitted_string = false;
    let yaml_documents = !render.has_split_doc
        && render.output_config.output_format == OutputFormat::Yaml
        && !render.output_config.no_doc;
    let origins = render.origins.filter(|_| yaml_documents);
    let printed_origins = PrintedOrigins::default();
    for (i, result) in results.iter().enumerate() {
        let (value, tree) = eval_all_result_tree(i, result, results.len(), render);
        let own_marker = prints_own_marker(&value, &tree);
        let origin = origins.map(|origins| origins[i]);
        let wants_doc_separator = match origin {
            Some(origin) => printed_origins.separates(origin),
            None => yaml_documents && render.several_documents,
        };
        let mut doc_streamed = i > 0;
        let separator = if render.has_split_doc {
            // The filter explicitly marks its outputs as separate
            // documents (`split_doc`); route through the same state
            // machine every other output path uses for that, or no
            // separator is ever written here at all. Deferred into
            // `output_value` under `-0`, same as every other arm here.
            split_doc_state.write_separator(writer, render.output_config, own_marker)?
        } else if wants_doc_separator && i > 0 && !render.output_config.nul_output && !own_marker {
            // `---` BETWEEN results (not before the first) -- deliberately
            // different from --slurp's no-separator convention, since
            // eval-all is explicitly a multi-document-stream feature (#715).
            //
            // Skipped under `-0` (#1709 code review): a NUL-checked
            // result can still fail `output_value`'s own check, and
            // writing this eagerly would leave a stray `---` for a
            // document whose own content never made it out -- same bug
            // class the M2 streaming path's `PendingSeparator` exists
            // to close. `output_value` writes it lazily instead, below,
            // once its own check has passed.
            writeln!(writer, "---")?;
            None
        } else {
            (wants_doc_separator && render.output_config.nul_output).then_some(DocSeparatorArgs {
                doc_streamed: &mut doc_streamed,
                no_doc: render.output_config.no_doc,
                own_marker,
            })
        };
        any_truthy |= !jq::yq_owned_no_match(result);
        emitted_string |= matches!(result, OwnedValue::String(_));
        output_value(writer, &value, &tree, render.output_config, separator)?;
        if let Some(origin) = origin {
            printed_origins.printed(origin);
        }
    }
    Ok(EvalAllRenderOutcome {
        any_truthy,
        emitted_string,
    })
}

/// Parameters for [`render_inplace_doc_results`], shared by the initial DOM render and the `-i`
/// `--unwrapScalar=false` fallback (#8520).
struct InplaceDocRender<'a> {
    is_multi_doc: bool,
    has_split_doc: bool,
    has_front_matter_body: bool,
    output_config: &'a OutputConfig,
    args_output_format_is_yaml: bool,
}

/// Outcome of [`render_inplace_doc_results`].
struct InplaceRenderOutcome {
    buffer: Vec<u8>,
    any_real_output: bool,
    any_truthy: bool,
    emitted_string: bool,
}

/// Render evaluated `--inplace` documents into a byte buffer (#1349, #8520).
fn render_inplace_doc_results(
    doc_results: &[Vec<ResultWithComments>],
    render: &InplaceDocRender<'_>,
) -> Result<InplaceRenderOutcome> {
    let mut buffer = Vec::new();
    let mut any_real_output = false;
    let mut any_truthy = false;
    let mut emitted_string = false;
    {
        let mut buf_writer = BufWriter::new(&mut buffer);
        let mut split_doc_state = SplitDocState::new(render.has_split_doc);
        // Tracks "has any *earlier* document in this file already had real output" (#1497).
        let mut any_doc_output_this_file = false;
        for results in doc_results {
            let mut doc_had_output = false;
            for (result, comments) in results {
                let wants_doc_separator = !doc_had_output
                    && !render.has_split_doc
                    && render.output_config.output_format == OutputFormat::Yaml
                    && !render.output_config.no_doc
                    && render.is_multi_doc
                    && !render.has_front_matter_body
                    && any_doc_output_this_file;
                let defer_to_nul_check = wants_doc_separator && render.output_config.nul_output;
                let own_marker = prints_own_marker(result, comments);
                if wants_doc_separator && !render.output_config.nul_output && !own_marker {
                    writeln!(buf_writer, "---")?;
                }
                if !defer_to_nul_check {
                    doc_had_output = true;
                    any_doc_output_this_file = true;
                }
                let split_separator = split_doc_state.write_separator(
                    &mut buf_writer,
                    render.output_config,
                    own_marker,
                )?;
                any_truthy |= !jq::yq_result_no_match(
                    result,
                    comments.meta(),
                    render.args_output_format_is_yaml,
                );
                emitted_string |= matches!(result, OwnedValue::String(_));
                let separator = split_separator.or_else(|| {
                    defer_to_nul_check.then_some(DocSeparatorArgs {
                        doc_streamed: &mut any_doc_output_this_file,
                        no_doc: render.output_config.no_doc,
                        own_marker,
                    })
                });
                output_value(
                    &mut buf_writer,
                    result,
                    comments,
                    render.output_config,
                    separator,
                )?;
                if defer_to_nul_check {
                    doc_had_output = true;
                }
                any_real_output = true;
            }
        }
        buf_writer.flush()?;
    }
    Ok(InplaceRenderOutcome {
        buffer,
        any_real_output,
        any_truthy,
        emitted_string,
    })
}

/// Replace the contents of an `-i` file.
fn write_in_place(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes)
        .with_context(|| format!("failed to write to file: {}", path.display()))
}

#[cfg(test)]
mod tests;
