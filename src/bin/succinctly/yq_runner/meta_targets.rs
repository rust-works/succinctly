//! The paths and effects of metadata writes, and splitting a program into stages around them.

use super::*;

/// One step of the path a resolved `Expr::MetaAssign` write (#798) addresses
/// in a result document -- owned rather than borrowed from the AST like
/// [`TreeStep`], because it comes out of evaluating `path(TARGET)` against
/// the document, not out of the target's syntax. That is what lets `.[]`,
/// `..`, `.a[-1]` and a computed `.[(.i)]` resolve at every candidate the
/// same way a static `.a.b` does (real yq writes every candidate:
/// `.[] line_comment = "hi"` on `a: 1\nb: 2` => `a: 1 # hi` / `b: 2 # hi`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum MetaPathStep {
    Key(String),
    Index(usize),
}

/// The concrete effect of one resolved `Expr::MetaAssign` write (#798),
/// computed once by [`resolve_meta_assign_writes`] before any per-result
/// `CommentTree` exists to mutate.
pub(super) enum MetaEffect {
    /// The stored comment text (see [`meta_comment_text`]), or `None` to
    /// clear -- an empty-string RHS, matching `comments=""`'s clearing
    /// behaviour (live-verified against pinned yq: `.a line_comment = ""`
    /// on `a: 1 # x` => `a: 1`).
    LineComment(Option<String>),
    Style(&'static str),
    /// `... style = "x"` on the keys of the mapping at the write's path (#7069), those it had when
    /// the write ran: see [`restyle_keys`]. `merge` bit 0 sets block style on `<<` lists; bit 1 is
    /// set for bare `...` (all keys).
    KeyStyle {
        style: &'static str,
        keys: Vec<String>,
        merge: u8,
    },
    /// `tag = "!!str"` (#2796): the text the right-hand side gave, applied as go-yaml's encoder
    /// does ([`apply_tag`]): written unless it is the tag the scalar resolves to anyway, and
    /// `!!str` quotes a scalar that would read back as another type. An empty text clears the tag.
    Tag(String),
    /// A [`Self::Tag`] whose node a later stage gave a new value (#2796, `untag_replaced_values`):
    /// the node has no written tag, neither that one nor the document's, and keeps its value.
    Untag,
    /// The core tag a [`Self::Tag`] left on a node whose value no later stage replaces (#10097):
    /// outside YAML the node is the type its tag says, see [`type_by_tag`].
    TypedBy(String),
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
    /// `.a.b head_comment = "x"` and friends on a mapping value or sequence item in a block
    /// collection (#2796). yq prints what is set on such a node where go-yaml's emitter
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

/// How what prints a result reads a tag a write gave a scalar (#10097).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TagReader {
    /// YAML prints the tag, or a later stage reads the result: the value stays as it is.
    Keeps,
    /// `-o json` types the text by the tag, and refuses one that is no number of its type.
    Json,
    /// `-o toml` prints the text bare under any tag but `!!str`, and no entry for a `!!null`.
    Toml,
}

/// One resolved metadata write: which node, and what to do to it.
pub(super) struct ResolvedMetaWrite {
    /// The assignment this write came from, among those of the pipe (#2796): the targets of one
    /// `PATHS head_comment = "x"` share it, and are judged against the comments the pipe had
    /// before it, not against what its own earlier targets deposited.
    pub(super) batch: usize,
    pub(super) path: Vec<MetaPathStep>,
    /// The write addresses the mapping *key* node of the member at `path` (`...` visits those;
    /// `..` and a path do not) rather than its value (#2796). For [`MetaEffect::KeyStyle`] it is
    /// every key of the mapping at `path` (#7069).
    pub(super) on_key: bool,
    pub(super) effect: MetaEffect,
}

/// The [`MetaSlot`]s this write pass can actually apply. `tag` already errors from
/// `eval_meta_assign` (`src/jq/eval.rs`) during the real evaluation this
/// pass runs *before* -- nothing to resolve for it here, and reporting
/// again would double the diagnostic. `head_comment`/`foot_comment`/`comments` apply only as
/// the clearing form `= ""` (#2796); a non-empty text is reported from here.
#[derive(Clone, Copy)]
pub(super) enum WritableSlot {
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
    pub(super) fn of(slot: MetaSlot) -> Option<Self> {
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
pub(super) fn validate_style(s: &str) -> Option<&'static str> {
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
pub(super) fn meta_comment_text(s: &str) -> Option<String> {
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
pub(super) fn meta_anchor_name(s: &str) -> Result<Option<String>, EvalError> {
    anchor_or_alias_name(s, "anchor")
}

/// The anchor name an `alias = s` write points at (#5483; `None` for an empty text, which yq
/// leaves alone, unlike `anchor = ""`, which clears), or real yq's refusal. The emitter checks an
/// alias name by the same rule as an anchor name ([`meta_anchor_name`]): `x y`, `a,b`, `a:b` and
/// `é` are refused, `&q`, `*q` and `5` (the text of a number) are accepted. Every row is captured
/// from yq v4.53.3.
pub(super) fn meta_alias_name(s: &str) -> Result<Option<String>, EvalError> {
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
pub(super) fn plain_scalar_text(value: &OwnedValue) -> Option<String> {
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
pub(super) fn meta_path_from_value(
    path: &OwnedValue,
    current: &OwnedValue,
) -> Option<Vec<MetaPathStep>> {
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
pub(super) fn owned_value_at<'v>(
    value: &'v OwnedValue,
    path: &[MetaPathStep],
) -> Option<&'v OwnedValue> {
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
pub(super) fn owned_value_at_mut<'v>(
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
pub(super) fn evaluate_input_quiet(input: &OwnedValue, expr: &jq::Expr) -> Option<Vec<OwnedValue>> {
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
pub(super) fn count_meta_assigns(expr: &Expr) -> usize {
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
pub(super) fn leading_def_names<'e>(expr: &'e Expr, out: &mut Vec<&'e str>) {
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
        // A spelled integer key (`.[0x1]`, #7999) or literal bracket key (`.[~]`, #4136).
        Expr::IndexExpr { .. } => stage.static_bracket_target().is_some(),
        // `Paren`, `Optional` and `Pipe` never reach here: `flatten_pipe_stages` has already
        // looked through them.
        _ => false,
    }
}

/// Does `expr` have a top-level metadata write that comes after a navigation stage, or after a
/// stage that calls a `def` (#2679)?
pub(super) fn meta_write_behind_navigation(expr: &Expr) -> bool {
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
pub(super) fn calls_any_def(stage: &Expr, defs: &[&str]) -> bool {
    jq::walk::any_subexpr(
        stage,
        &mut |e| matches!(e, Expr::FuncCall { name, .. } if defs.contains(&name.as_str())),
    )
}

/// The top-level pipe stages of `expr`, flattened through `Paren`/
/// `Optional`/`Shared` and a leading `def`'s `then` -- the same shapes
/// [`is_alias_sensitive_assign`]'s `is_shape_preserving` sees through, so a
/// metadata write it admitted is a stage here.
pub(super) fn flatten_pipe_stages<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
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
pub(super) fn is_value_identity_stage(stage: &Expr) -> bool {
    matches!(
        stage,
        Expr::Identity | Expr::Builtin(Builtin::Debug | Builtin::DebugMsg(_))
    )
}

/// Whether `builtin` answers a metadata slot of the node it is evaluated at: the cursor
/// metadata set the evaluator shares, plus whether a node is an alias and which file it is from.
pub(super) fn is_node_metadata_slot(builtin: &Builtin) -> bool {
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

/// Whether every `select` of `stages` compares tags and reads nothing else of its node (#10116). In a
/// document with an alias the cursor answers such a condition as yq does; one that compares the
/// node's value (`. == "v"`) reads through an alias there, where yq compares the alias itself.
fn selects_compare_tags_only(stages: &[&Expr]) -> bool {
    !stages.iter().any(|stage| {
        jq::walk::any_subexpr(stage, &mut |e| match e {
            Expr::Builtin(Builtin::Select(cond)) => !compares_tags_only(cond),
            Expr::If { .. } => true,
            _ => false,
        })
    })
}

/// Whether one of the nodes `prefix` answers is an alias, or cannot be told not to be one.
fn names_an_alias<W: AsRef<[u64]> + Clone>(cursor: YamlCursor<'_, W>, prefix: &[&Expr]) -> bool {
    cursor_answers(cursor, prefix, Builtin::Kind).is_none_or(|kinds| {
        kinds
            .iter()
            .any(|kind| matches!(kind, OwnedValue::String(kind) if kind == "alias"))
    })
}

/// Whether the navigation `updated` stands on an alias anywhere on its way (#10116), so that two of
/// the paths it answers can name one node.
fn passes_an_alias<W: AsRef<[u64]> + Clone>(cursor: YamlCursor<'_, W>, updated: &Expr) -> bool {
    comma_alternatives(&[updated]).is_none_or(|ways| {
        ways.iter()
            .any(|way| (1..=way.len()).any(|len| names_an_alias(cursor, &way[..len])))
    })
}

/// Whether `write` computes what it writes from the node it writes to (`+=`, `|= upcase`).
fn calculates_from_its_node(write: &Expr) -> bool {
    match strip_parens(write) {
        Expr::Update { filter, .. } => !is_closed_literal(filter),
        Expr::CompoundAssign { .. } | Expr::AlternativeAssign { .. } => true,
        _ => false,
    }
}

/// What a write does with the values of the nodes it selects.
#[derive(Clone, Copy)]
struct WriteEffect {
    /// [`calculates_from_its_node`].
    calculates: bool,
    /// It writes node metadata alone, or nothing (`|= .`).
    keeps_values: bool,
}

impl WriteEffect {
    fn of(write: &Expr) -> Self {
        let keeps_values = match strip_parens(write) {
            Expr::Update { filter, .. } => matches!(strip_parens(filter), Expr::Identity),
            Expr::MetaAssign { slot, value, .. } => match slot {
                MetaSlot::LineComment | MetaSlot::Style | MetaSlot::Anchor | MetaSlot::Tag => true,
                // Any text but the clearing one is refused (#2796), and stays so.
                MetaSlot::HeadComment | MetaSlot::FootComment | MetaSlot::Comments => {
                    matches!(strip_parens(value), Expr::Literal(Literal::String(text)) if text.is_empty())
                }
                MetaSlot::Explode | MetaSlot::Alias | MetaSlot::KeyName => false,
            },
            _ => false,
        };
        Self {
            calculates: calculates_from_its_node(write),
            keeps_values,
        }
    }
}

/// Leave out of `paths` those to the value of a `<<` and to what is written in place there, given
/// the line and column of the node each path names (#10210).
///
/// The owned value holds the merged members in place of the `<<`, so a write through such a path
/// created a `"<<": null` that took the merge's place. A `<<` that merges nothing is an entry of the
/// owned value, so a path that names it stays. Below one written in place a `path` can also start
/// at the `<<` itself (`["k"]` for `.svc."<<".k`), which names another node or none. One that names
/// the node it is the path of stays: a member of a `<<` of the root, or `.svc.k`.
#[cold]
#[inline(never)]
fn leave_out_merge_values<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    lines: &[OwnedValue],
    columns: &[OwnedValue],
    paths: &mut Vec<Expr>,
) {
    if [lines.len(), columns.len()] != [paths.len(); 2] {
        return; // patchcov: coverage tolerate-line reason="unreachable: the same selection answers one path, line and column for each node"
    }
    let merged = succinctly::yaml::merge_value_positions(cursor);
    let mut positions = lines.iter().zip(columns);
    paths.retain(|path| {
        let at = positions
            .next()
            .and_then(|(line, column)| line.as_i64().zip(column.as_i64()));
        let Some((at, merges)) = at.and_then(|at| merged.get_key_value(&at)) else {
            return true;
        };
        if jq::walk::any_subexpr(
            path,
            &mut |step| matches!(step, Expr::Field(key) if key == "<<"),
        ) {
            return !merges;
        }
        matches!(
            eval_with_cursor_using::<YqSemantics, _>(path, cursor),
            GenericResult::OneCursor(node)
                if *at == (DocumentCursor::line(&node) as i64, DocumentCursor::column(&node) as i64)
        )
    });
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
pub(super) fn retarget_write(
    expr: &Expr,
    retarget: &mut dyn FnMut(&Expr) -> Option<Expr>,
) -> Option<Expr> {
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
pub(super) fn resolve_metadata_write_targets<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    resolve_metadata_write_targets_in(cursor, expr, &[])
}

/// `parts` as one pipe, with the stages of a part that is a pipe among the others: a stage after a
/// pipe in a pipe reads no node metadata (`(del(.b) | .m |= .) | .q = (.m | line_comment)`), where
/// one after its last stage does (#10117).
fn pipe_spliced(parts: impl IntoIterator<Item = Expr>) -> Expr {
    let mut stages = Vec::new();
    for part in parts {
        match part {
            Expr::Pipe(inner) => stages.extend(inner.iter().cloned()),
            stage => stages.push(stage),
        }
    }
    Expr::pipe(stages)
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
                    .map(|rest| pipe_spliced([Expr::Identity, rest]))
            }
            _ => {
                if let Some(resolved) = resolve_del_after_writes(cursor, stages, defs) {
                    return Some(resolved);
                }
                let first = stages.first()?;
                let first = resolve_metadata_write_targets_in(cursor, first, defs)?;
                let rest = stages.iter().skip(1).cloned();
                Some(pipe_spliced(std::iter::once(first).chain(rest)))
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
            // `.x |= with_entries(select(.value | tag == "!foo"))` (#10117).
            if let Some(resolved) = resolve_update_entries_by_tag(cursor, write) {
                return Some(resolved);
            }
            // `.x |= (select(tag == "!foo") | f)` is `(.x | select(tag == "!foo")) |= f` (#10061).
            if let Some(resolved) = resolve_select_body(cursor, write, defs) {
                return Some(resolved);
            }
            let deleting = is_del(write);
            let meta_slot = match strip_parens(write) {
                Expr::MetaAssign { slot, .. } => Some(*slot),
                _ => None,
            };
            let effect = WriteEffect::of(write);
            retarget_write(write, &mut |target| {
                let resolved =
                    cursor_metadata_target(cursor, target, defs, deleting, meta_slot, effect, None)
                        .or_else(|| kept_items_target(cursor, target));
                if resolved.is_none() && deleting {
                    return picked_item_target(cursor, target);
                }
                resolved
            })
        }
    }
}

/// `NAV | min | REST` (or `max`) with the sequence item it picks named by its index (#4476), so that
/// every presentation pass sees an ordinary `del()` and each comment stays with its item.
///
/// `None` for any other target, and for one that picks from anything but a sequence of the document
/// with no alias among its items: yq compares an alias by its own node, which the evaluator answers.
/// An alias elsewhere, or one the navigation goes through, does not change what is picked.
#[cold]
#[inline(never)]
fn picked_item_target<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    target: &Expr,
) -> Option<Expr> {
    let mut stages = Vec::new();
    flatten_plain_pipe(target, &mut stages);
    let at = stages.iter().position(|stage| {
        matches!(
            strip_parens(stage),
            Expr::Builtin(Builtin::Min | Builtin::Max)
        )
    })?;
    let (nav, rest) = (&stages[..at], &stages[at + 1..]);
    let steps =
        |stage: &&Expr| is_key_or_index(stage) || matches!(strip_parens(stage), Expr::Identity);
    // A static delete through a `<<` writes the merged member out as the mapping's own; the walk
    // keeps the `<<`.
    if !nav.iter().all(steps) || succinctly::yaml::may_hold_merge_keys(cursor) {
        return None;
    }
    let mut named: Vec<Expr> = nav.iter().map(|stage| (*stage).clone()).collect();
    if named.is_empty() {
        named.push(Expr::Identity);
    }
    let GenericResult::OneCursor(node) =
        eval_with_cursor_using::<YqSemantics, _>(&Expr::pipe(named.clone()), cursor)
    else {
        return None;
    };
    let YamlValue::Sequence(mut items) = node.resolve_alias_target_cursor()?.value() else {
        return None;
    };
    while let Some((item, rest)) = items.uncons_resolved_cursor() {
        if item.is_alias() {
            return None;
        }
        items = rest;
    }
    let keys = cursor_answers(cursor, &stages[..=at], Builtin::Key)?;
    let [OwnedValue::Int(index)] = keys.as_slice() else {
        return None;
    };
    named.push(Expr::index(*index));
    named.extend(rest.iter().map(|stage| (*stage).clone()));
    Some(Expr::pipe(named))
}

/// `(NAV - B)[i] | REST` and `(NAV - B)[] | REST` with each item the subtraction keeps named by its
/// index in `NAV` (#10240): yq's `-` answers a list of the left side's own nodes, so a write through
/// it lands on them. A comma is taken where every member is such a target or one existing node.
///
/// `None` where the evaluator could tell two items apart otherwise than yq (a tag, a timestamp, an
/// alias in the list, a merge key), or where a member names no item: the target then runs as written.
#[cold]
#[inline(never)]
fn kept_items_target<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    target: &Expr,
) -> Option<Expr> {
    if !jq::walk::any_subexpr(target, &mut |e| {
        matches!(
            e,
            Expr::Arithmetic {
                op: ArithOp::Sub,
                ..
            }
        )
    }) || cursor.index().has_explicit_tags()
        || succinctly::yaml::may_hold_merge_keys(cursor)
        || holds_timestamp(cursor)
    {
        return None;
    }
    let _quiet = QuietQueries::enter(true);
    let members = match strip_parens(target) {
        Expr::Comma(members) => members.as_slice(),
        _ => std::slice::from_ref(target),
    };
    let mut items = Vec::new();
    for member in members {
        let mut stages = Vec::new();
        flatten_plain_pipe(member, &mut stages);
        if stages.iter().all(|stage| is_key_or_index(stage)) {
            // A missing node is created as the comma is walked, which could change what is kept.
            if !matches!(
                eval_with_cursor_using::<YqSemantics, _>(member, cursor),
                GenericResult::OneCursor(_)
            ) {
                return None;
            }
            items.push(member.clone());
        } else {
            items.extend(kept_items(cursor, &stages)?);
        }
    }
    Some(match items.len() {
        1 => items.remove(0),
        _ => Expr::Paren(Box::new(Expr::Comma(items))),
    })
}

/// The static path of each item `stages` names through a subtraction: see [`kept_items_target`].
fn kept_items<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    stages: &[&Expr],
) -> Option<Vec<Expr>> {
    let (at, left, right) =
        stages
            .iter()
            .enumerate()
            .find_map(|(at, stage)| match strip_parens(stage) {
                Expr::Arithmetic {
                    op: ArithOp::Sub,
                    left,
                    right,
                    ..
                } => Some((at, left, right)),
                _ => None,
            })?;
    let (step, rest) = stages[at + 1..].split_first()?;
    let mut list = stages[..at].to_vec();
    flatten_plain_pipe(left, &mut list);
    let here = |stage: &&Expr| matches!(strip_parens(stage), Expr::Identity);
    if !list
        .iter()
        .all(|stage| is_key_or_index(stage) || here(stage))
        || !rest
            .iter()
            .all(|stage| is_key_or_index(stage) || matches!(strip_parens(stage), Expr::Iterate))
    {
        return None;
    }
    // The right side is run once more, so it may only build a value from literals and navigation.
    let (mut plain, mut reads) = (true, false);
    jq::walk::any_subexpr(right, &mut |e| {
        match e {
            Expr::Literal(_)
            | Expr::Negate(_)
            | Expr::Array(_)
            | Expr::Object(_)
            | Expr::Comma(_)
            | Expr::Paren(_)
            | Expr::Pipe(_)
            | Expr::Builtin(Builtin::Empty) => {}
            Expr::Identity | Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => reads = true,
            _ => plain = false,
        }
        !plain
    });
    // yq compares an alias as a node of its own, equal to no value.
    let descent = Expr::RecursiveDescent;
    let mut below = list.clone();
    below.push(&descent);
    if !plain || (cursor.index().has_aliases() && (reads || names_an_alias(cursor, &below))) {
        return None;
    }
    let value = |stages: &[&Expr]| -> Option<OwnedValue> {
        let query = Expr::pipe(stages.iter().map(|stage| (*stage).clone()).collect());
        let [value] = <[OwnedValue; 1]>::try_from(query_answers(cursor, &query)?).ok()?;
        Some(value)
    };
    let mut removed = stages[..at].to_vec();
    removed.push(right);
    let kept = jq::yq_array_subtract_kept(&value(&list)?, &value(&removed)?)?;
    // The evaluator's own answer has to hold as many items.
    if !matches!(value(&stages[..=at])?, OwnedValue::Array(items) if items.len() == kept.len()) {
        return None;
    }
    let named = match strip_parens(step) {
        Expr::Iterate => kept.as_slice(),
        Expr::Index { idx, key: None } => {
            std::slice::from_ref(kept.get(resolve_index(*idx, kept.len())?)?)
        }
        _ => return None,
    };
    list.retain(|stage| !here(stage));
    let targets: Vec<Expr> = named
        .iter()
        .filter_map(|item| i64::try_from(*item).ok())
        .map(|item| {
            let mut path: Vec<Expr> = list.iter().map(|stage| (*stage).clone()).collect();
            path.push(Expr::index(item));
            path.extend(rest.iter().map(|stage| (*stage).clone()));
            Expr::pipe(path)
        })
        .collect();
    (!targets.is_empty()).then_some(targets)
}

/// Resolve a yq `ireduce` fold used as a write/`del()` target to plain document path(s) up front
/// (#8057), so every presentation, anchor/comment, `= null`, `parent`, multi-doc, and `-i` pass
/// sees an ordinary path write.
///
/// Only folds whose provenance stays on genuine document nodes are rewritten (never arithmetic,
/// literals, or constructed values). Errors, `break`/`halt`, side effects, and `def` calls are
/// left untouched so `#8036` error ordering and control flow stay identical.
pub(super) fn resolve_fold_write_targets<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    if !jq::walk::any_subexpr(expr, &mut |e| matches!(e, Expr::Reduce { .. })) {
        return None;
    }
    let run = |q: &Expr| -> Option<Vec<OwnedValue>> {
        let mut s = ErrorSink::silent();
        let r = CoreRoute::inner(None);
        let res = evaluate_yaml_cursor_core(cursor, q, &mut s, false, false, false, r).ok()?;
        (!s.hit()).then(|| res.into_iter().map(|(v, _)| v).collect())
    };
    // The paths of a fold name each key as the document spells it (#10114), but for one that an
    // UPDATE selects by its value in `path`, which stays that value.
    let eval = |q: &Expr| match q {
        Expr::Pipe(stages)
            if matches!(
                &stages[..],
                [Expr::Reduce { .. }, Expr::Builtin(Builtin::PathNoArg)]
            ) =>
        {
            match spelled_key_paths(&run, q, false)? {
                Ok(paths) => Some(paths),
                Err(UnspelledPaths) => run(q),
            }
        }
        _ => run(q),
    };
    let exists = |s: &[OwnedValue]| {
        navigation_for(&OwnedValue::Array(s.to_vec().into())).is_some_and(|n| {
            matches!(
                eval_with_cursor_using::<YqSemantics, _>(&n, cursor),
                GenericResult::OneCursor(_)
            )
        })
    };
    let merges = || succinctly::yaml::may_hold_merge_keys(cursor);
    let src = FoldSource::Cursor(cursor.is_container(), &eval, &exists, &merges);
    resolve_fold_write_targets_in(&src, expr)
}

/// [`resolve_fold_write_targets`] for owned-value evaluation (`-p=json -i` and `--slurp`, #8057).
pub(super) fn resolve_fold_write_targets_owned(input: &OwnedValue, expr: &Expr) -> Option<Expr> {
    jq::walk::any_subexpr(expr, &mut |e| matches!(e, Expr::Reduce { .. }))
        .then(|| resolve_fold_write_targets_in(&FoldSource::Owned(input), expr))
        .flatten()
}

/// [`resolve_fold_write_targets`] across an `--eval-all` document list (#8057).
#[cold]
#[inline(never)]
pub(super) fn resolve_eval_all_fold_write_targets(
    docs: &[(OwnedValue, usize, usize, bool)],
    expr: &Expr,
) -> Option<Expr> {
    (!docs.is_empty() && jq::walk::any_subexpr(expr, &mut |e| matches!(e, Expr::Reduce { .. })))
        .then(|| resolve_fold_write_targets_in(&FoldSource::EvalAll(docs), expr))
        .flatten()
}

enum FoldSource<'a> {
    Owned(&'a OwnedValue),
    EvalAll(&'a [(OwnedValue, usize, usize, bool)]),
    Cursor(
        bool,
        &'a dyn Fn(&Expr) -> Option<Vec<OwnedValue>>,
        &'a dyn Fn(&[OwnedValue]) -> bool,
        &'a dyn Fn() -> bool,
    ),
    /// What the stages `prefix` leave of `src` (#10078): the one `value` they answer, whose path
    /// in `src` is `base`.
    Later {
        src: &'a Self,
        prefix: &'a [Expr],
        base: &'a [OwnedValue],
        value: &'a OwnedValue,
    },
}

impl FoldSource<'_> {
    fn may_hold_merge_keys(&self) -> bool {
        match self {
            Self::Cursor(.., merges) => merges(),
            Self::Later { src, .. } => src.may_hold_merge_keys(),
            Self::Owned(_) | Self::EvalAll(_) => false,
        }
    }

    fn eval(&self, q: &Expr) -> Option<Vec<OwnedValue>> {
        match self {
            Self::Owned(v) => evaluate_input_quiet(v, q),
            Self::Cursor(_, eval, ..) => eval(q),
            Self::Later { src, prefix, .. } => {
                let mut stages = prefix.to_vec();
                stages.push(q.clone());
                src.eval(&Expr::Pipe(stages.into()))
            }
            Self::EvalAll(docs) => {
                let mut s = ErrorSink::silent();
                let out = jq::with_stderr_muted(|| {
                    let (r, _) =
                        jq::eval_documents_together_with_origins::<Vec<u64>, YqSemantics>(q, docs);
                    query_result_to_owned_values(r, &mut s)
                });
                (!s.hit() && s.halted().is_none()).then_some(out)
            }
        }
    }
}

#[cold]
#[inline(never)]
fn resolve_fold_write_targets_in(cursor: &FoldSource<'_>, expr: &Expr) -> Option<Expr> {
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
                let first = resolve_fold_write_targets_in(cursor, stages.first()?);
                let later = !matches!(cursor, FoldSource::EvalAll(_))
                    && stages.iter().skip(1).any(writes_through_fold);
                if first.is_none() && !later {
                    return None;
                }
                let mut stages = stages.to_vec();
                let mut changed = first.is_some();
                if let Some(first) = first {
                    stages[0] = first;
                }
                if later {
                    changed |= resolve_later_fold_writes(cursor, &mut stages);
                }
                changed.then(|| Expr::Pipe(stages.into()))
            }
        },
        write => {
            let role = match strip_parens(write) {
                Expr::Assign { .. } => 1u8,
                Expr::Builtin(Builtin::Del(_)) => 2u8,
                _ => 0u8,
            };
            let mut null_rhs = false;
            let out = retarget_write(write, &mut |target| {
                let (e, n) = resolve_fold_target(cursor, target, role, false)?;
                null_rhs = n;
                Some(e)
            })?;
            match (null_rhs, out) {
                (true, Expr::Assign { path, .. }) => Some(Expr::Assign {
                    path,
                    value: Box::new(Expr::Literal(Literal::Null)),
                }),
                (_, other) => Some(other),
            }
        }
    }
}

/// Whether `stage` holds a write or a `del()` whose target holds an `ireduce` (#10078).
fn writes_through_fold(stage: &Expr) -> bool {
    jq::walk::any_subexpr(stage, &mut |e| {
        let target = match e {
            Expr::Assign { path: target, .. }
            | Expr::Update { path: target, .. }
            | Expr::CompoundAssign { path: target, .. }
            | Expr::AlternativeAssign { path: target, .. }
            | Expr::MetaAssign { target, .. }
            | Expr::Builtin(Builtin::Del(target)) => target,
            _ => return false,
        };
        jq::walk::any_subexpr(target, &mut |e| matches!(e, Expr::Reduce { .. }))
    })
}

/// Resolve the fold targets of the stages after the first (#10078), each on what the stages before
/// it leave. Returns whether any changed.
///
/// Ends at the first stage left with a fold target. The evaluator drops or refuses that write, and
/// each stage after it would pay for one more run of the ones before.
fn resolve_later_fold_writes(cursor: &FoldSource<'_>, stages: &mut [Expr]) -> bool {
    let mut changed = false;
    while let Some(at) = stages.iter().position(writes_through_fold) {
        let (prefix, rest) = stages.split_at_mut(at);
        let Some(resolved) = resolve_later_fold_write(cursor, prefix, &rest[0]) else {
            break;
        };
        rest[0] = resolved;
        changed = true;
    }
    changed
}

/// `stage` with its fold targets resolved on what `prefix` answers (#10078).
///
/// `None`, to run as written, unless each stage of `prefix` leaves the nodes below its answer their
/// places ([`keeps_places`]), and `prefix` can be run once more and answers exactly one node: yq
/// folds the whole list of nodes at once, which one path per node does not say. Nor on a document
/// that may hold a merge key: the path of a merged member names a key that may be another node's.
fn resolve_later_fold_write(
    cursor: &FoldSource<'_>,
    prefix: &[Expr],
    stage: &Expr,
) -> Option<Expr> {
    let repeats = |stage: &Expr| {
        !condition_has_effect(stage)
            && !jq::walk::contains_builtin(stage, |b| matches!(b, Builtin::Now | Builtin::Shuffle))
    };
    if prefix.is_empty()
        || !prefix
            .iter()
            .all(|stage| keeps_places(stage) && repeats(stage))
        || cursor.may_hold_merge_keys()
    {
        return None;
    }
    let mut probe = prefix.to_vec();
    probe.push(Expr::Comma(vec![
        Expr::Builtin(Builtin::PathNoArg),
        Expr::Identity,
    ]));
    let answers = cursor.eval(&Expr::Pipe(probe.into()))?;
    let [OwnedValue::Array(base), value] = answers.as_slice() else {
        return None;
    };
    let later = FoldSource::Later {
        src: cursor,
        prefix,
        base,
        value,
    };
    resolve_fold_write_targets_in(&later, stage)
}

/// Whether the nodes below what `stage` answers still have their places (#10078): a navigation, or
/// a write of a plain value below its input.
///
/// Nothing else is listed. Below a built node (`{..}`, `keys`, `with_entries`) the place of a fold's
/// result is lost and reads as the root, which a write would then replace.
fn keeps_places(stage: &Expr) -> bool {
    fn is_below(target: &Expr) -> bool {
        match strip_parens(target) {
            Expr::Pipe(steps) => steps.iter().all(is_below),
            step => is_key_or_index(step),
        }
    }
    fn is_plain(value: &Expr) -> bool {
        match strip_parens(value) {
            Expr::Literal(_) => true,
            Expr::Arithmetic { left, right, .. } => is_plain(left) && is_plain(right),
            value => is_below(value),
        }
    }
    fn is_plain_update(filter: &Expr) -> bool {
        match strip_parens(filter) {
            Expr::Identity => true,
            Expr::Arithmetic { left, right, .. } => is_plain_update(left) && is_plain_update(right),
            filter => is_plain(filter),
        }
    }
    match strip_parens(stage) {
        Expr::Identity | Expr::Iterate => true,
        Expr::Builtin(Builtin::Select(condition)) => !holds_write(condition),
        Expr::Pipe(stages) => stages.iter().all(keeps_places),
        Expr::Assign { path, value }
        | Expr::CompoundAssign { path, value, .. }
        | Expr::MetaAssign {
            target: path,
            value,
            ..
        } => is_below(path) && is_plain(value),
        Expr::Update { path, filter } => is_below(path) && is_plain_update(filter),
        Expr::Builtin(Builtin::Del(path)) => is_below(path),
        step => is_key_or_index(step),
    }
}

/// Whether `target` holds what a [`FoldSource::Later`] does not answer (#10078): a read of more of a
/// node than its value and its place, which a stage before the write may have changed and a probe
/// runs without, or a `..`, which goes into an alias here and not in yq.
fn is_open_later(target: &Expr) -> bool {
    jq::walk::any_subexpr(target, &mut |e| {
        matches!(e, Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys)
    }) || jq::walk::contains_builtin(target, |b| {
        is_node_context_read(b)
            && !matches!(
                b,
                Builtin::Key
                    | Builtin::IsKey
                    | Builtin::PathNoArg
                    | Builtin::Parent
                    | Builtin::ParentN(_)
            )
    })
}

/// `path`, which a [`FoldSource::Later`] fold answers from the document's root, from `base` on.
///
/// `None` for a node outside `base`, for a key that a write would read as a glob, and for an integer
/// that is no key of its mapping in `value`, the node at `base`: a path writes the key `0x1F` as
/// `31`, and a write there would add that key.
fn path_below(base: &[OwnedValue], value: &OwnedValue, path: &OwnedValue) -> Option<OwnedValue> {
    let OwnedValue::Array(steps) = path else {
        return None; // patchcov: coverage tolerate-line reason="unreachable: `path` answers an array"
    };
    let below = steps.strip_prefix(base)?;
    let mut at = Some(value);
    let named = below.iter().all(|step| {
        let node = at;
        at = node.and_then(|node| step_on_owned(node, step));
        match (node, step) {
            (_, OwnedValue::String(key)) => !key.contains(['*', '?']),
            (Some(OwnedValue::Object(_)), _) => at.is_some(),
            _ => true,
        }
    });
    named.then(|| OwnedValue::Array(below.to_vec().into()))
}

/// Resolve a write/`del()` target (or comma members) containing a document-node `ireduce` fold to
/// plain (or `--eval-all` origin-scoped) path navigation(s), or `empty` when no node matches
/// (#8057). `role`: 1 = `=`, 2 = `del`, 0 = other. Returned bool marks yq's missing-key `= null`.
#[cold]
#[inline(never)]
fn resolve_fold_target(
    cursor: &FoldSource<'_>,
    target: &Expr,
    role: u8,
    in_comma: bool,
) -> Option<(Expr, bool)> {
    if let Expr::Comma(members) = strip_parens(target) {
        let mut changed = false;
        let later = matches!(cursor, FoldSource::Later { .. });
        let holds_fold =
            |e: &Expr| jq::walk::any_subexpr(e, &mut |e| matches!(e, Expr::Reduce { .. }));
        let mut as_written = false;
        let members = members
            .iter()
            .map(|member| {
                let resolved = resolve_fold_target(cursor, member, role, true);
                as_written |= later && resolved.is_none() && holds_fold(member);
                changed |= resolved.is_some();
                resolved.map_or_else(|| member.clone(), |(e, _)| e)
            })
            .collect();
        // A write to some of its members would be neither yq's nor the one it was (#10078).
        return (changed && !as_written)
            .then(|| (Expr::Paren(Box::new(Expr::Comma(members))), false));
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
    let ok_container = match cursor {
        FoldSource::Cursor(c, ..) => *c,
        FoldSource::Owned(v) | FoldSource::Later { value: v, .. } => {
            matches!(v, OwnedValue::Object(_) | OwnedValue::Array(_))
        }
        FoldSource::EvalAll(_) => true,
    };
    if (role == 1 && !ok_container)
        || condition_has_effect(target)
        || calls_a_def(target)
        || holds_write(target)
        || jq::walk::any_subexpr(target, &mut |e| {
            matches!(e, Expr::Break(_) | Expr::Label { .. } | Expr::Error(_))
        })
        || (matches!(cursor, FoldSource::Later { .. }) && is_open_later(target))
    {
        return None;
    }
    let resolved_init = if matches!(strip_parens(init), Expr::Reduce { .. }) {
        Some(resolve_fold_target(cursor, init, role, true)?.0)
    } else {
        None
    };
    let effective_init = resolved_init.as_ref().unwrap_or(init);
    if !fold_returns_doc_node(input, patterns, effective_init, update, true, None, &[]) {
        return None;
    }
    let (source, var, _) = fold_target_parts(input, patterns)?;
    // A later fold that reaches no node writes nothing already, and its `del` keeps its error.
    let no_node = || {
        (!matches!(cursor, FoldSource::Later { .. }))
            .then_some((Expr::Builtin(Builtin::Empty), false))
    };
    if matches!(strip_parens(effective_init), Expr::Literal(_)) && cursor.eval(source)?.is_empty() {
        return no_node();
    }
    // So does a `del` whose source reads a key that is not there, or that climbs with `parent`.
    if let (2, FoldSource::Later { value, .. }) = (role, cursor) {
        if jq::walk::contains_builtin(target, |b| {
            matches!(b, Builtin::Parent | Builtin::ParentN(_))
        }) {
            return None;
        }
        let read = probe_fold_targets(cursor, source)?;
        let is_there = |(_, path): &ProbedTarget| {
            path.as_array()
                .is_some_and(|s| steps_exist_on_owned(value, s))
        };
        if read.len() != cursor.eval(source)?.len() || !read.iter().all(is_there) {
            return None;
        }
    }
    let rewritten_fold = resolved_init.map(|init| Expr::Reduce {
        input: input.clone(),
        patterns: patterns.clone(),
        init: Box::new(init),
        update: update.clone(),
    });
    let probed = probe_fold_targets(cursor, rewritten_fold.as_ref().unwrap_or(fold))?;
    if probed.is_empty() {
        return no_node();
    }
    let passthrough = matches!(strip_parens(update), Expr::Identity | Expr::Var(_));
    let uses_var = !passthrough
        && jq::walk::any_subexpr(update, &mut |e| matches!(e, Expr::Var(v) if v == var));
    let mut targets = Vec::with_capacity(probed.len());
    let mut assign_nulls = 0usize;
    for (origin, path) in probed {
        let nav = navigation_for(&path)?;
        let OwnedValue::Array(steps) = path else {
            return None; // patchcov: coverage tolerate-line reason="unreachable: navigation_for matched Array"
        };
        let missing = match cursor {
            FoldSource::Cursor(_, _, exists, _) => first_missing(&steps, *exists),
            FoldSource::Owned(d) | FoldSource::Later { value: d, .. } => {
                first_missing(&steps, &|s| steps_exist_on_owned(d, s))
            }
            FoldSource::EvalAll(docs) => {
                let (fi, di) = origin?;
                let doc = &docs.iter().find(|(_, f, d, _)| *f == fi && *d == di)?.0;
                if role == 1 && !matches!(doc, OwnedValue::Object(_) | OwnedValue::Array(_)) {
                    return None;
                }
                first_missing(&steps, &|s| steps_exist_on_owned(doc, s))
            }
        };
        if let Some(first_missing) = missing {
            if role == 2 && matches!(cursor, FoldSource::Later { .. }) {
                return None;
            }
            if role != 2 && uses_var {
                return None;
            }
            if role == 1
                && !passthrough
                && classify_missing_assign(&steps, first_missing, source, in_comma)?
            {
                assign_nulls += 1;
            }
        }
        targets.push((origin, steps, nav));
    }
    if assign_nulls > 0 && assign_nulls != targets.len() {
        return None;
    }
    if role == 2 {
        if let Some(last) = targets.iter().rposition(|(_, s, _)| s.is_empty()) {
            targets.drain(..last);
            let root = targets[0].0;
            targets.retain(|(o, s, _)| s.is_empty() || *o != root);
        }
    }
    let mut matched: Vec<Expr> = match cursor {
        FoldSource::EvalAll(docs) if docs.len() > 1 => {
            if targets.len() == docs.len()
                && targets
                    .iter()
                    .zip(*docs)
                    .all(|((o, s, _), (_, f, d, _))| *o == Some((*f, *d)) && *s == targets[0].1)
            {
                vec![targets.remove(0).2]
            } else {
                targets
                    .into_iter()
                    .map(|(o, _, nav)| origin_scoped_nav(o.unwrap_or((0, 0)), nav))
                    .collect()
            }
        }
        _ => targets.into_iter().map(|(_, _, nav)| nav).collect(),
    };
    let expr = if matched.len() == 1 {
        matched.remove(0)
    } else {
        Expr::Paren(Box::new(Expr::Comma(matched)))
    };
    Some((expr, assign_nulls > 0))
}

type ProbedTarget = (Option<(usize, usize)>, OwnedValue);

fn probe_fold_targets(src: &FoldSource<'_>, fold: &Expr) -> Option<Vec<ProbedTarget>> {
    use Builtin::{DocumentIndex, FileIndex, PathNoArg, Select};
    let path = Expr::Builtin(PathNoArg);
    if !matches!(src, FoldSource::EvalAll(_)) {
        let ps = src.eval(&Expr::pipe(vec![fold.clone(), path]))?;
        if let FoldSource::Later { base, value, .. } = src {
            let below = |path: &OwnedValue| Some((None, path_below(base, value, path)?));
            return ps.iter().map(below).collect();
        }
        return Some(ps.into_iter().map(|v| (None, v)).collect());
    }
    let cond = Expr::pipe(vec![path.clone(), Expr::Literal(Literal::Bool(true))]);
    let di = Expr::pipe(vec![
        Expr::Builtin(Select(Box::new(cond))),
        Expr::Builtin(DocumentIndex),
    ]);
    let query = Expr::pipe(vec![
        fold.clone(),
        Expr::Comma(vec![Expr::Builtin(FileIndex), di, path]),
    ]);
    let probed = src.eval(&query)?;
    if !probed.len().is_multiple_of(3) {
        return None; // patchcov: coverage tolerate-line reason="unreachable: three union branches"
    }
    let count = probed.len() / 3;
    (0..count)
        .map(|i| match (&probed[i], &probed[count + i]) {
            (OwnedValue::Int(fi), OwnedValue::Int(di)) => Some((
                Some((usize::try_from(*fi).ok()?, usize::try_from(*di).ok()?)),
                probed[2 * count + i].clone(),
            )),
            _ => None, // patchcov: coverage tolerate-line reason="unreachable: fi/di emit ints"
        })
        .collect()
}

fn origin_scoped_nav((fi, di): (usize, usize), nav: Expr) -> Expr {
    use jq::CompareOp::Eq;
    let eq = |b, n| Expr::compare(Eq, Expr::Builtin(b), Expr::Literal(Literal::Int(n as i64)));
    let cond = Expr::And(
        Box::new(eq(Builtin::FileIndex, fi)),
        Box::new(eq(Builtin::DocumentIndex, di)),
    );
    let sel = Expr::Builtin(Builtin::Select(Box::new(cond)));
    if matches!(nav, Expr::Identity) {
        sel
    } else {
        Expr::Pipe(vec![sel, nav].into())
    }
}

fn step_on_owned<'v>(node: &'v OwnedValue, step: &OwnedValue) -> Option<&'v OwnedValue> {
    match (node, step) {
        (OwnedValue::Object(m), OwnedValue::String(k)) => m.get(k.as_str()),
        (OwnedValue::Object(m), OwnedValue::Int(i)) => m.get(&i.to_string()),
        (OwnedValue::Array(a), OwnedValue::Int(i)) => a.get(usize::try_from(*i).ok()?),
        _ => None,
    }
}

fn steps_exist_on_owned(val: &OwnedValue, steps: &[OwnedValue]) -> bool {
    steps.iter().try_fold(val, step_on_owned).is_some()
}

fn first_missing(steps: &[OwnedValue], exists: &dyn Fn(&[OwnedValue]) -> bool) -> Option<usize> {
    (1..=steps.len())
        .find(|&n| !exists(&steps[..n]))
        .map(|n| n - 1)
}

fn classify_missing_assign(
    steps: &[OwnedValue],
    idx: usize,
    source: &Expr,
    in_comma: bool,
) -> Option<bool> {
    if !jq::walk::any_subexpr(source, &mut |e| {
        matches!(e, Expr::Iterate | Expr::RecursiveDescent)
    }) {
        return Some(false);
    }
    let null_ok = !in_comma && matches!(steps[idx], OwnedValue::String(_));
    if matches!(strip_parens(source), Expr::RecursiveDescent) {
        return null_ok.then_some(true);
    }
    fn flat<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>) {
        match strip_optional(e) {
            Expr::Pipe(s) => s.iter().for_each(|x| flat(x, out)),
            x => out.push(x),
        }
    }
    let mut stages = Vec::new();
    flat(source, &mut stages);
    let mut prefix =
        matches!(stages.pop(), Some(Expr::Iterate)).then(|| Vec::with_capacity(stages.len()))?;
    for s in stages {
        match s {
            Expr::Identity => {}
            Expr::Field(k) => prefix.push(OwnedValue::String(k.as_str().into())),
            Expr::Index { idx, .. } if *idx >= 0 => prefix.push(OwnedValue::Int(*idx)),
            _ => return None,
        }
    }
    (prefix != steps[..idx])
        .then_some(false)
        .or_else(|| null_ok.then_some(true))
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
                    // The node's text (`$x | to_yaml`), bound bare: a string, never a node (#10076).
                    _ => None,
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
    /// `Q` is a `..` that selects by tag ([`descends_by_tag`]), which can answer the node it starts
    /// at: the write is the flat one only where [`selects_only_below`] says so.
    descends: bool,
}

/// `flat` as the flat write, `del(PATH | Q)` for `PATH |= del(Q)`, resolved on the cursor; `None`
/// where the cursor would not run it as yq runs the nested write, which then runs as written:
///
/// - on a document with a merge key, where the `path` of a selected merged member has no prefix,
///   and for `|=` and the compound operators on one with an alias;
/// - where one updated node holds another, or a `del` would reach one list item from two of them;
/// - where the target reaches a missing node or iterates a null, which yq's traversal creates and
///   the flat write does not;
/// - where no updated node is there to select on;
/// - for a `..` that selects by tag, where it may select an updated node ([`selects_only_below`]).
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
    if flat.descends && !selects_only_below(cursor, flat)? {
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
    let paths = key_paths(cursor, &[&select_null])?;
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

/// Whether the `..` of `flat` selects nothing but nodes below the updated ones (#10155): each of those
/// is a mapping or a sequence, is listed once, and is not itself selected, as one tagged `!foo` is by
/// `.. | select(tag == "!foo")`. Never in a document with an alias.
fn selects_only_below<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    flat: &FlatUpdate,
) -> Option<bool> {
    if cursor.index().has_aliases() {
        return Some(false);
    }
    let kinds = cursor_answers(cursor, &[&flat.updated], Builtin::Kind)?;
    let is = |kind: &OwnedValue, name: &str| matches!(kind, OwnedValue::String(k) if k == name);
    if !kinds.iter().all(|kind| is(kind, "map") || is(kind, "seq")) {
        return Some(false);
    }
    let updated = cursor_answers(cursor, &[&flat.updated], Builtin::PathNoArg)?;
    let selected = cursor_answers(cursor, &[&flat.updated, &flat.target], Builtin::PathNoArg)?;
    let (starts, selected) = (path_keys(&updated), path_keys(&selected));
    Some(starts.len() == updated.len() && starts.is_disjoint(&selected))
}

/// `PATH |= (select(C) | f)`, whose `C` compares only the `tag` or `type` of the node or of a key
/// below it, as `(PATH | select(C)) |= f` resolved on the cursor (#10061): the body runs over the
/// owned value, which answers the tag of a plain scalar for `!foo x` and `!!binary aGk=`.
///
/// `None`, where the body runs as written, unless the two are one write in yq:
///
/// - `f` answers nothing where the `select` does ([`answers_nothing_for_nothing`]);
/// - no updated node is written before the condition of another reads it: none is listed twice or
///   shared by an alias or a merge key, and none below a selected one (nor, for a condition that
///   reads below its node, below any) is updated too;
/// - every node on the way is there and has a path that names it, as yq's traversal creates the
///   missing ones and a write by paths does not.
#[cold]
#[inline(never)]
fn resolve_select_body<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    write: &Expr,
    defs: &[&Expr],
) -> Option<Expr> {
    let Expr::Update { path, filter } = strip_parens(write) else {
        return None;
    };
    let path = &**path;
    let steps_only = is_pure_navigation(path)
        && !jq::walk::any_subexpr(path, &mut |e| {
            matches!(e, Expr::RecursiveDescentWithKeys | Expr::Slice { .. })
        });
    let mut filter = &**filter;
    let mut selects = Vec::new();
    while let Some((select, rest)) = with_body_select(filter) {
        selects.push(select);
        filter = rest;
    }
    let in_with = !selects.is_empty();
    let mut stages = Vec::new();
    flatten_plain_pipe(filter, &mut stages);
    let at = stages
        .iter()
        .take_while(|stage| matches!(strip_parens(stage), Expr::Builtin(Builtin::Select(_))))
        .count();
    let body = stages.split_off(at);
    selects.extend(stages);
    let by_tag = selects.iter().all(|stage| {
        matches!(strip_parens(stage), Expr::Builtin(Builtin::Select(cond))
            if compares_tags_only(cond))
    });
    if !steps_only
        || !by_tag
        || selects.is_empty()
        || body.is_empty()
        || !body.iter().all(|stage| answers_nothing_for_nothing(stage))
        || cursor.index().has_aliases()
        || succinctly::yaml::may_hold_merge_keys(cursor)
    {
        return None;
    }
    let mut selection = vec![path.clone()];
    selection.extend(selects.iter().map(|stage| (*stage).clone()));
    let selection = Expr::pipe(selection);
    // A refusal is an `error(...)`, which the write as it stands does not raise.
    let effect = WriteEffect {
        calculates: true,
        keeps_values: false,
    };
    let target = cursor_metadata_target(cursor, &selection, defs, false, None, effect, None)
        .filter(|target| !jq::walk::any_subexpr(target, &mut |e| matches!(e, Expr::Error(_))))?;
    let named = comma_alternatives(&[path])?
        .iter()
        .all(|way| reaches_nodes(cursor, Vec::new(), way) && paths_name_the_keys(cursor, way));
    if !named {
        return None;
    }
    let updated = cursor_answers(cursor, &[path], Builtin::PathNoArg)?;
    let selected = cursor_answers(cursor, &[&selection], Builtin::PathNoArg)?;
    let (all, selected) = (path_keys(&updated), path_keys(&selected));
    let reads_below = selects
        .iter()
        .any(|stage| jq::walk::any_subexpr(stage, &mut |e| matches!(e, Expr::Field(_))));
    let written_first = if reads_below { &all } else { &selected };
    if all.len() != updated.len() || holds_any_of(written_first, &all) {
        return None;
    }
    // The parentheses tell a `|=`, which yq runs last node first, from a `with` (#9506).
    let body = pipe_of(&body);
    Some(Expr::Update {
        path: Box::new(target),
        filter: Box::new(if in_with {
            body
        } else {
            Expr::Paren(Box::new(body))
        }),
    })
}

/// The `select(C)` and the writes behind it of a `with(PATH; select(C) | W)` body, which the parser
/// spells `if (reduce select(C) as $_ (false; true)) then W else . end`.
fn with_body_select(body: &Expr) -> Option<(&Expr, &Expr)> {
    let Expr::If {
        cond,
        then_branch,
        else_branch,
    } = body
    else {
        return None;
    };
    let Expr::Reduce {
        input,
        init,
        update,
        ..
    } = &**cond
    else {
        return None;
    };
    (matches!(**else_branch, Expr::Identity)
        && matches!(**input, Expr::Builtin(Builtin::Select(_)))
        && matches!(**init, Expr::Literal(Literal::Bool(false)))
        && matches!(**update, Expr::Literal(Literal::Bool(true))))
    .then_some((&**input, &**then_branch))
}

/// Whether a `select` condition does nothing but compare the `tag` or `type` of its node, or of a
/// key below it (`.k | tag == "!foo"`), with string literals.
fn compares_tags_only(cond: &Expr) -> bool {
    let reads_tag = |e: &Expr| matches!(e, Expr::Builtin(Builtin::Tag | Builtin::Type));
    let is_text = |e: &Expr| matches!(e, Expr::Literal(Literal::String(_)));
    match strip_parens(cond) {
        Expr::And(left, right) | Expr::Or(left, right) => {
            compares_tags_only(left) && compares_tags_only(right)
        }
        Expr::Compare {
            op: jq::CompareOp::Eq | jq::CompareOp::Ne,
            left,
            right,
        } => {
            let (left, right) = (strip_parens(left), strip_parens(right));
            (reads_tag(left) && is_text(right)) || (is_text(left) && reads_tag(right))
        }
        Expr::Pipe(stages) => {
            let mut rest = stages
                .iter()
                .skip_while(|stage| matches!(strip_parens(stage), Expr::Field(_)));
            rest.next().is_some_and(compares_tags_only)
                && rest.all(|stage| matches!(strip_parens(stage), Expr::Not))
        }
        _ => false,
    }
}

/// Whether yq answers nothing from `stage` where the stage before it answered nothing. A literal is
/// answered all the same (`.[] |= (select(tag == "!foo") | "r")` writes `r` to every node), and so
/// are `[.]`, `"a\(.)"`, `. and true` and `"z" // .`, so only the forms known to are taken.
fn answers_nothing_for_nothing(stage: &Expr) -> bool {
    let nothing = answers_nothing_for_nothing;
    let operand = |e: &Expr| nothing(e) || is_plain_literal(e);
    match strip_parens(stage) {
        Expr::Format(_) => true,
        Expr::Pipe(stages) => stages.iter().all(nothing),
        Expr::Alternative(left, right) => nothing(left) && operand(right),
        Expr::Arithmetic { left, right, .. } => {
            operand(left) && operand(right) && (nothing(left) || nothing(right))
        }
        Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. } => {
            is_pure_navigation(path) && operand(value)
        }
        Expr::Update { path, filter } => is_pure_navigation(path) && operand(filter),
        Expr::Builtin(builtin) => match builtin {
            Builtin::Del(target) => is_pure_navigation(target),
            Builtin::Split(by) | Builtin::Join(by) => is_plain_literal(by),
            Builtin::Sub(pattern, with) => is_plain_literal(pattern) && is_plain_literal(with),
            other => matches!(
                other,
                Builtin::Upcase
                    | Builtin::Downcase
                    | Builtin::Trim
                    | Builtin::Length
                    | Builtin::ToString
                    | Builtin::ToNumber
                    | Builtin::ToJson
                    | Builtin::Keys
                    | Builtin::Sort
                    | Builtin::Reverse
                    | Builtin::Unique
            ),
        },
        other => is_pure_navigation(other),
    }
}

/// Whether the path of each node the steps of `way` pass ends in the key as the document spells it.
/// A path writes `0x1F` as `31`, which names another key.
fn paths_name_the_keys<W: AsRef<[u64]> + Clone>(cursor: YamlCursor<'_, W>, way: &[&Expr]) -> bool {
    let key = Expr::Builtin(Builtin::Key);
    (1..=way.len()).all(|end| {
        let mut keys = way[..end].to_vec();
        let paths = cursor_answers(cursor, &keys, Builtin::PathNoArg);
        keys.push(&key);
        let texts = cursor_answers(cursor, &keys, Builtin::ToString);
        paths.zip(texts).is_some_and(|(paths, texts)| {
            // The root has no key.
            let steps: Vec<&OwnedValue> = paths
                .iter()
                .filter_map(|path| path.as_array()?.last())
                .collect();
            steps.len() == texts.len()
                && steps.iter().zip(&texts).all(|pair| match pair {
                    (OwnedValue::Int(idx), OwnedValue::String(text)) => *idx.to_string() == **text,
                    (step, text) => *step == text,
                })
        })
    })
}

/// Whether one of the nodes at `paths` is inside another; a node listed twice is not.
fn holds_one_another(paths: &[OwnedValue]) -> bool {
    let keys = path_keys(paths);
    holds_any_of(&keys, &keys)
}

/// Whether a node of `inner` is inside one of `outer`.
fn holds_any_of(
    outer: &BTreeSet<Vec<Result<i64, &str>>>,
    inner: &BTreeSet<Vec<Result<i64, &str>>>,
) -> bool {
    inner
        .iter()
        .any(|key| (0..key.len()).any(|len| outer.contains(&key[..len])))
}

/// The steps of each of `paths`, each path once.
fn path_keys(paths: &[OwnedValue]) -> BTreeSet<Vec<Result<i64, &str>>> {
    paths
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
        .collect()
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
    query_answers(cursor, &question(prefix, ask))
}

/// `prefix | ask`.
fn question(prefix: &[&Expr], ask: Builtin) -> Expr {
    let stages: Vec<Expr> = prefix
        .iter()
        .map(|stage| (*stage).clone())
        .chain([Expr::Builtin(ask)])
        .collect();
    Expr::Pipe(stages.into())
}

thread_local! {
    /// Whether [`query_answers`] prints no error (#10215).
    static QUIET_QUERIES: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// Quiet [`query_answers`] until dropped, where `quiet`.
struct QuietQueries(bool);

impl QuietQueries {
    fn enter(quiet: bool) -> Self {
        Self(QUIET_QUERIES.with(|cell| cell.replace(cell.get() || quiet)))
    }
}

impl Drop for QuietQueries {
    fn drop(&mut self) {
        QUIET_QUERIES.with(|cell| cell.set(self.0));
    }
}

/// What `query` answers on the document, `None` where it raises an error.
fn query_answers<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    query: &Expr,
) -> Option<Vec<OwnedValue>> {
    let mut scratch = if QUIET_QUERIES.with(core::cell::Cell::get) {
        ErrorSink::silent()
    } else {
        ErrorSink::default()
    };
    let results = evaluate_yaml_cursor_core(
        cursor,
        query,
        &mut scratch,
        false,
        false,
        false,
        CoreRoute::inner(None),
    )
    .ok()?;
    (!scratch.hit()).then(|| results.into_iter().map(|(value, _)| value).collect())
}

/// The path of each node `prefix` answers, for a write to go to: see [`answered_key_paths`].
fn key_paths<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    prefix: &[&Expr],
) -> Option<Vec<OwnedValue>> {
    answered_key_paths(cursor, &question(prefix, Builtin::PathNoArg), false)?.ok()
}

/// The second run of [`answered_key_paths`] did not spell the paths of the first: a write to them
/// would go to another key, so it is refused.
struct UnspelledPaths;

/// The paths `query` answers, each key as the document spells it (#10106): a `path` writes `0x1F`
/// as `31`, and a write there adds that key. `None` where `query` raises an error.
///
/// The keys are spelled in a second run. A condition that reads `path` can select otherwise in it,
/// or raise an error, so it is made only where a path of the first names the value of such a key
/// (`last_only`: in its last step, the only one the caller writes), and the nodes are those of the
/// first, in its order.
fn answered_key_paths<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    query: &Expr,
    last_only: bool,
) -> Option<Result<Vec<OwnedValue>, UnspelledPaths>> {
    spelled_key_paths(&|query| query_answers(cursor, query), query, last_only)
}

/// [`answered_key_paths`] of a `query` that `answers` runs.
fn spelled_key_paths(
    answers: &dyn Fn(&Expr) -> Option<Vec<OwnedValue>>,
    query: &Expr,
    last_only: bool,
) -> Option<Result<Vec<OwnedValue>, UnspelledPaths>> {
    let (paths, met) = jq::key_spelling::noting(|| answers(query));
    let paths = paths?;
    // The path of a key node (`...`) ends in the text of its value.
    let lists_keys = !met.is_empty()
        && jq::walk::any_subexpr(query, &mut |e| matches!(e, Expr::RecursiveDescentWithKeys));
    let names_met = |step: &OwnedValue| match step {
        OwnedValue::Int(value) => met.contains(value),
        OwnedValue::String(text) if lists_keys => {
            jq::yq_parse_int64(text.as_str()).is_some_and(|value| met.contains(&value))
        }
        _ => false,
    };
    let respelled = !met.is_empty()
        && paths.iter().any(|path| {
            path.as_array().is_some_and(|steps| {
                let from = if last_only {
                    steps.len().saturating_sub(1)
                } else {
                    0
                };
                steps[from..].iter().any(names_met)
            })
        });
    if !respelled {
        return Some(Ok(paths));
    }
    let spelled = jq::key_spelling::keeping(|| answers(query));
    let mut spelled = spelled.unwrap_or_default().into_iter();
    let found: Option<Vec<OwnedValue>> = paths
        .iter()
        .map(|path| spelled.find(|spelled| is_path_spelled(path, spelled)))
        .collect();
    Some(found.ok_or(UnspelledPaths))
}

/// Whether `spelled` is `path` with the integer keys as the document writes them.
fn is_path_spelled(path: &OwnedValue, spelled: &OwnedValue) -> bool {
    let (Some(path), Some(spelled)) = (path.as_array(), spelled.as_array()) else {
        return false;
    };
    path.len() == spelled.len()
        && path.iter().zip(spelled.iter()).all(|(step, text)| {
            let OwnedValue::String(text) = text else {
                return step == text;
            };
            let value = jq::yq_parse_int64(text.as_str());
            match step {
                OwnedValue::Int(idx) => value == Some(*idx),
                // The path of a key node (`...`) ends in the text of its value.
                OwnedValue::String(step) => {
                    step == text || value.is_some_and(|value| value.to_string() == step.as_str())
                }
                _ => false,
            }
        })
}

pub(super) fn is_null(tag: &OwnedValue) -> bool {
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
/// `parent`, or does more than navigate and filter. A `del(Q)` or `Q = v` whose `Q` is a `..` that
/// selects by tag is taken too (#10155), for [`resolve_flat_update`] to ask the document about.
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
    let descends = !stays_below
        && matches!(inner, Expr::Builtin(Builtin::Del(_)) | Expr::Assign { .. })
        && descends_by_tag(target);
    (stays_below || descends).then(|| FlatUpdate {
        updated: (**path).clone(),
        inner: inner.clone(),
        target: (**target).clone(),
        descends,
    })
}

/// Whether `target` is `.. | select(C)`, with any number of `select`s that each do nothing but compare
/// the `tag` or `type` of their own node with a literal.
fn descends_by_tag(target: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(target, &mut stages);
    let compares_its_tag = |stage: &&Expr| {
        matches!(strip_parens(stage), Expr::Builtin(Builtin::Select(cond))
            if compares_tags_only(cond)
                && !jq::walk::any_subexpr(cond, &mut |e| matches!(e, Expr::Field(_))))
    };
    stages.len() > 1
        && matches!(strip_parens(stages[0]), Expr::RecursiveDescent)
        && stages[1..].iter().all(compares_its_tag)
}

/// Whether `expr` builds its value from literals alone.
pub(super) fn is_plain_literal(expr: &Expr) -> bool {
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
    let has_aliases = cursor.index().has_aliases();
    let more_than_a_timestamp = selects_by_node_metadata(&selection)
        || (selects_by_tag(&selection) && cursor.index().has_explicit_tags());
    let needs_cursor = more_than_a_timestamp
        || (selects_by_tag(&selection)
            && compares_a_timestamp_tag(&selection)
            && (!has_aliases || selects_compare_tags_only(&[&selection]))
            && holds_timestamp(cursor));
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
    let paths = key_paths(cursor, &[&updated])?;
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
    // Each node is rewritten in turn: one reached again through an alias, or an item whose
    // condition reads below it, would be asked about after an earlier rewrite (#10116). And an
    // alias an item is or holds would be written out, as its anchor can be in another of them.
    if !more_than_a_timestamp && has_aliases && paths.len() > 1 {
        let reads_below = jq::walk::any_subexpr(&selection, &mut |e| matches!(e, Expr::Field(_)));
        let within_items = [
            &updated,
            &Expr::Iterate,
            &selection,
            &Expr::RecursiveDescent,
        ];
        if reads_below || passes_an_alias(cursor, &updated) || names_an_alias(cursor, &within_items)
        {
            return None;
        }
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
        let below = [&node_nav, &Expr::Iterate, &selection];
        let selected = if seq_len.is_some() {
            cursor_answers(cursor, &below, Builtin::PathNoArg)?
        } else {
            match answered_key_paths(cursor, &question(&below, Builtin::PathNoArg), true)? {
                Ok(selected) => selected,
                // As written, the body would select on the owned value and empty the node.
                Err(UnspelledPaths) => {
                    return Some(Expr::Update {
                        path: Box::new(path_refusal(UNRESOLVED_SELECTION)),
                        filter: Box::new(Expr::Identity),
                    });
                }
            }
        };
        if let Some(len) = seq_len.filter(|_| transform.is_none() && !has_aliases) {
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

/// `(PATH, [select(C), ..], [f, ..])` of `PATH |= with_entries(select(C) | f)`, or of the same body
/// between `to_entries` and `from_entries`, where a `C` reads a `tag` or a `type` (#10117).
///
/// `None` where `f` can answer something for an entry the `select` drops
/// ([`answers_nothing_for_nothing`]), and where a `C` has an effect or asks for more than the nodes
/// of its entry.
fn extract_update_entries(write: &Expr) -> Option<(Expr, Vec<&Expr>, Vec<&Expr>)> {
    use Builtin as B;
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
    if let Some((updated, selects, body)) = extract_update_entries(filter) {
        return Some((Expr::pipe(vec![(**path).clone(), updated]), selects, body));
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(strip_parens(filter), &mut stages);
    let entry_body = match stages[..] {
        [Expr::Builtin(B::WithEntries(body))]
        | [Expr::Builtin(B::ToEntries), Expr::Builtin(B::Map(body)), Expr::Builtin(B::FromEntries)] => {
            body
        }
        _ => return None,
    };
    let mut selects = Vec::new();
    flatten_plain_pipe(entry_body, &mut selects);
    let at = selects
        .iter()
        .take_while(|stage| matches!(strip_parens(stage), Expr::Builtin(B::Select(_))))
        .count();
    let body = selects.split_off(at);
    let by_tag = selects
        .iter()
        .any(|select| jq::walk::contains_builtin(select, |b| matches!(b, B::Tag | B::Type)));
    let asks_for_more = selects.iter().any(|select| {
        condition_has_effect(select)
            || jq::walk::any_subexpr(select, &mut |e| {
                matches!(
                    e,
                    Expr::Builtin(
                        B::Parent
                            | B::ParentN(_)
                            | B::Key
                            | B::PathNoArg
                            | B::EvalExpr(..)
                            | B::Load(..)
                    ) | Expr::FuncCall { .. }
                        | Expr::DefCall { .. }
                )
            })
    });
    (by_tag && !asks_for_more && body.iter().all(|stage| answers_nothing_for_nothing(stage)))
        .then(|| ((**path).clone(), selects, body))
}

/// `PATH |= with_entries(select(C) | f)`, whose `C` reads a `tag`, as the `del` of the members it
/// drops and `PATH |= with_entries(f)` over the others (#10117): the body runs over owned values,
/// which answer the tag of a plain scalar for `!foo x`.
///
/// `None`, where the body runs as written, unless the two are one write in yq:
///
/// - every updated node is a mapping of the document or a scalar, is there, is no alias (yq raises
///   for one), and is listed once; `with_entries` numbers the items of a sequence, which a `del`
///   would move;
/// - a path names each dropped member: yq deletes no integer key, nor one whose text is an integer
///   under another tag than `!!str` (`!!int "5"`), a collection key has no name in a path, and of a
///   key written twice it has one path for both.
#[cold]
#[inline(never)]
fn resolve_update_entries_by_tag<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    write: &Expr,
) -> Option<Expr> {
    let (updated, selects, body) = extract_update_entries(write)?;
    let index = cursor.index();
    let tagged = index.has_explicit_tags()
        || (!index.has_aliases()
            && selects
                .iter()
                .any(|select| compares_a_timestamp_tag(select))
            && holds_timestamp(cursor));
    if !tagged || succinctly::yaml::may_hold_merge_keys(cursor) {
        return None;
    }
    let of_updated = |ask: Builtin| cursor_answers(cursor, &[&updated], ask);
    let kinds = of_updated(Builtin::Kind)?;
    let own = kinds
        .iter()
        .all(|kind| matches!(kind, OwnedValue::String(kind) if matches!(kind.as_str(), "map" | "scalar")));
    let (lines, columns) = (of_updated(Builtin::Line)?, of_updated(Builtin::Column)?);
    let mut seen = BTreeSet::new();
    // A missing node is on no line, and a node reached twice is on one line and column.
    let listed_once = lines.iter().zip(&columns).all(|(line, column)| {
        !matches!(line, OwnedValue::Int(0)) && seen.insert((line.as_i64(), column.as_i64()))
    });
    if !own || !listed_once || holds_one_another(&of_updated(Builtin::PathNoArg)?) {
        return None;
    }
    // One answer for each entry, in order: how many times the `select`s keep it.
    let kept = Expr::Array(Box::new(pipe_of(&selects)));
    let to_entries = Expr::Builtin(Builtin::ToEntries);
    let entries = [&updated, &to_entries, &Expr::Iterate, &kept];
    let kept = cursor_answers(cursor, &entries, Builtin::Length)?;
    let key = Expr::Field("key".into());
    let keys = [&updated, &to_entries, &Expr::Iterate, &key];
    let key_tags = cursor_answers(cursor, &keys, Builtin::Tag)?;
    let members = [&updated, &Expr::Iterate];
    let names = cursor_answers(cursor, &members, Builtin::PathNoArg)?;
    let paths = key_paths(cursor, &members)?;
    if [kept.len(), key_tags.len(), paths.len()] != [names.len(); 3] {
        return None;
    }
    let mut dropped = Vec::new();
    for (((kept, tag), name), path) in kept.iter().zip(&key_tags).zip(&names).zip(&paths) {
        let is_text = matches!(tag, OwnedValue::String(tag) if tag == "!!str");
        match kept {
            OwnedValue::Int(1) => {}
            OwnedValue::Int(0) => match name.as_array()?.last()? {
                OwnedValue::String(key)
                    if !key.as_str().is_empty()
                        && (is_text || jq::yq_parse_int64(key.as_str()).is_none()) =>
                {
                    dropped.push(navigation_for(path)?);
                }
                _ => return None,
            },
            _ => return None,
        }
    }
    let body = if body.is_empty() {
        Expr::Identity
    } else {
        pipe_of(&body)
    };
    let written = Expr::Update {
        path: Box::new(updated),
        filter: Box::new(Expr::Builtin(Builtin::WithEntries(Box::new(body)))),
    };
    if dropped.is_empty() {
        return Some(written);
    }
    let del = Expr::Builtin(Builtin::Del(Box::new(Expr::comma(dropped))));
    Some(Expr::Pipe(vec![del, written].into()))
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
    meta_slot: Option<MetaSlot>,
    effect: WriteEffect,
    comma: Option<&Expr>,
) -> Option<Expr> {
    let is_meta_assign = meta_slot.is_some();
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
                    meta_slot,
                    effect,
                    comma.or(Some(target)),
                );
                changed |= resolved.is_some();
                resolved.unwrap_or_else(|| member.clone())
            })
            .collect();
        return changed.then(|| Expr::Paren(Box::new(Expr::Comma(members))));
    }
    // `(... | select(f)) style = "x"` resolves selected keys and values together against the
    // cursor inside `resolve_one_meta_assign` (#7069).
    if meta_slot == Some(MetaSlot::Style) && dots_select_branch(target) {
        return None;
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
    let has_aliases = cursor.index().has_aliases();
    // Asked once, and only by a target that compares with a tag a timestamp changes. A merge key
    // keeps the owned route, and so does an alias where a condition reads more than tags (#10116):
    // the cursor reads through them. So does a write to a `key` there: a rename takes one target,
    // and is refused over the several paths a selection can answer.
    let writes_a_key = meta_slot == Some(MetaSlot::KeyName)
        || (!deleting
            && tail
                .iter()
                .any(|stage| matches!(strip_parens(stage), Expr::Builtin(Builtin::Key))));
    let mut timestamps = None;
    let mut reads_timestamp = |stage: &Expr| {
        compares_a_timestamp_tag(stage)
            && !has_merge_keys
            && (!has_aliases || (!writes_a_key && selects_compare_tags_only(navigation)))
            && *timestamps.get_or_insert_with(|| holds_timestamp(cursor))
    };
    // Owned `bind_select_alias` resolves `tag` and `type` on untouched alias nodes directly
    // without merge keys or a reader tail (#8718), so only merge-key documents or reader-tailed
    // targets still need the cursor `alias_tag` route (#8480).
    let aliases = deleting && has_aliases && (has_merge_keys || !tail.is_empty());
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
    // #10215: a selection by `parent` or `path` that the owned route does not place drops the
    // write there. Where nothing else asks for the cursor, a target it cannot resolve runs as
    // written instead of refusing.
    let by_place = !has_aliases
        && !has_merge_keys
        && tail.is_empty()
        && selects_by_place(navigation, deleting);
    let only_place = by_place && !filters;
    // A target that runs as written where it cannot be resolved raises its own errors then.
    let _quiet = QuietQueries::enter(only_place);
    filters |= by_place;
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
    // rewritten, the inner paths name something else. And so does one that computes from the alias
    // it selects, whose anchor's value is not the alias node's own (#10116).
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
        let computes_from_an_alias =
            effect.calculates && has_aliases && names_an_alias(cursor, navigation);
        if !reaches || moves_paths || wildcard_unwritable || computes_from_an_alias {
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
        && has_aliases;
    if owned_handles_alias_kind {
        return None;
    }
    let navigation_expr = Expr::pipe(navigation.iter().map(|stage| (*stage).clone()).collect());
    let refusal = |why: &str| (!only_alias_tag && !only_place).then(|| path_refusal(why));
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
    // `stages | ask`, inside the definitions the write is below.
    let query_of = |stages: &[&Expr], ask: Builtin| -> Expr {
        let mut selection: Vec<Expr> = stages.iter().map(|stage| (*stage).clone()).collect();
        // One flat pipe for a wildcard: `path` after a nested one names the wrong nodes (#9336).
        if !stages
            .iter()
            .any(|stage| jq::walk::any_subexpr(stage, &mut |e| e.is_yq_wildcard_key()))
        {
            selection = vec![Expr::pipe(selection)];
        }
        selection.push(Expr::Builtin(ask));
        let query = Expr::Pipe(selection.into());
        // Each definition is a copy of its `def` around the query.
        defs.iter().rev().fold(query, |query, def| {
            let mut def = (*def).clone();
            if let Expr::FuncDef { then, bound, .. } = &mut def {
                **then = query;
                *bound = succinctly::jq::FuncDefBound::default();
            } // patchcov: coverage tolerate-line reason="unreachable: resolve_metadata_write_targets_in pushes only FuncDef nodes into defs"
            def
        })
    };
    // The `path` of each output of `stages`, as the literal navigation to it. A selection the cursor
    // cannot finish (`select(style == "" or (. - 1) > 0)` over a string, an error in yq too) is not
    // run as written instead: the owned value would answer its metadata reads with their defaults
    // and keep nodes yq leaves, which a write then overwrites.
    let paths_of = |stages: &[&Expr]| -> Option<Vec<Expr>> {
        answered_key_paths(cursor, &query_of(stages, Builtin::PathNoArg), false)?
            .ok()?
            .iter()
            .map(navigation_for)
            .collect()
    };
    let Some(mut results) = paths_of(navigation) else {
        return refusal(UNRESOLVED_SELECTION);
    };
    if effect.keeps_values && has_merge_keys {
        let answers = |ask| query_answers(cursor, &query_of(navigation, ask));
        if let Some((lines, columns)) = answers(Builtin::Line).zip(answers(Builtin::Column)) {
            leave_out_merge_values(cursor, &lines, &columns, &mut results);
        }
    }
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

const UNRESOLVED_SELECTION: &str = "the selection could not be resolved on the document";

/// Whether a `select` of `navigation` reads `parent` or `path` where only the cursor places it
/// (#10215): not behind `...`, with no step in such a condition but one inside a pipe from `path`
/// (yq reads `parent["k"]` otherwise than the cursor does), and not a target of fields, indexes and
/// `[]` whose conditions the owned route places itself (#9644), which for a `del()` are those that
/// do not read `path`.
fn selects_by_place(navigation: &[&Expr], deleting: bool) -> bool {
    fn reads_place(cond: &Expr) -> bool {
        jq::walk::any_subexpr(cond, &mut |e| {
            matches!(
                e,
                Expr::Builtin(Builtin::PathNoArg | Builtin::Parent | Builtin::ParentN(_))
            )
        })
    }
    // `e` with each pipe that starts at `path` taken out.
    fn without_path_pipes(e: &Expr) -> Expr {
        match e {
            Expr::Pipe(stages)
                if stages.first().is_some_and(|first| {
                    matches!(strip_parens(first), Expr::Builtin(Builtin::PathNoArg))
                }) =>
            {
                Expr::Identity
            }
            _ => jq::walk::map_subexprs(e, &mut without_path_pipes),
        }
    }
    let (mut reads, mut steps, mut keys, mut paths) = (false, false, false, false);
    for stage in navigation {
        jq::walk::any_subexpr(stage, &mut |e| {
            match e {
                Expr::RecursiveDescentWithKeys => keys = true,
                Expr::Builtin(Builtin::Select(cond)) if reads_place(cond) => {
                    reads = true;
                    paths |= jq::walk::contains_builtin(cond, |b| matches!(b, Builtin::PathNoArg));
                    steps |= jq::walk::any_subexpr(&without_path_pipes(cond), &mut |part| {
                        matches!(
                            part,
                            Expr::Field(_)
                                | Expr::Index { .. }
                                | Expr::Slice { .. }
                                | Expr::Iterate
                                | Expr::IndexExpr { .. }
                                | Expr::SliceExpr { .. }
                        )
                    });
                }
                _ => {}
            }
            false
        });
    }
    reads
        && !steps
        && !keys
        && (deleting && paths
            || !navigation.iter().all(|stage| match strip_parens(stage) {
                Expr::Identity | Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => true,
                select @ Expr::Builtin(Builtin::Select(cond)) => {
                    !reads_place(cond) || jq::yq_places_select(select)
                }
                _ => false,
            }))
}

/// The target of a write that is refused.
fn path_refusal(why: &str) -> Expr {
    Expr::Error(Some(Box::new(Expr::Literal(Literal::String(
        format!("Invalid path expression: {why}").into(),
    )))))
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
pub(super) fn stage_needs_cursor_metadata(stage: &Expr) -> bool {
    let needs = |t: &Expr| {
        !tail_reads_stream_context(t)
            && ((selects_by_node_metadata(t) && jq::walk::uses_cursor_metadata_builtins(t))
                || selects_by_tag(t))
    };
    match strip_parens(stage) {
        Expr::As { expr, body, .. } if !holds_write(expr) => stage_needs_cursor_metadata(body),
        Expr::MetaAssign {
            target,
            slot: MetaSlot::Style,
            ..
        } if !tail_reads_stream_context(target)
            && jq::yq_meta_target_branches(target)
                .iter()
                .any(dots_select_branch) =>
        {
            true
        }
        other => {
            written_target(other).is_some_and(|t| needs(&t))
                // A `..` stays as written after an earlier stage (#10155): a string that stage wrote
                // can read as a timestamp once the document is read again.
                || flatten_update_write(other).is_some_and(|f| !f.descends && needs(&f.target))
                || extract_update_map_metadata(other).is_some_and(|(_, s, _, _)| needs(&s))
        }
    }
}

/// Split `PREFIX | STAGE | ...` where `STAGE` (index > 0) selects by re-indexable metadata (#9297).
pub(super) fn split_staged_metadata_write(expr: &Expr) -> Option<(Expr, Expr)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let at = stages.iter().enumerate().skip(1).find_map(|(i, s)| {
        if stage_needs_cursor_metadata(s) {
            return Some(i);
        }
        let Expr::Builtin(Builtin::Select(cond)) = strip_parens(s) else {
            return None;
        };
        let earlier = &stages[..i];
        let needs = !matches!(strip_parens(cond), Expr::Identity)
            && !stages[i..]
                .iter()
                .any(|stage| tail_reads_stream_context(stage))
            && earlier.iter().any(|e| count_meta_assigns(e) > 0)
            && (earlier.iter().copied().any(writes_tag)
                || jq::walk::uses_cursor_metadata_builtins(cond));
        needs.then_some(i)
    })?;
    Some((pipe_of(&stages[..at]), pipe_of(&stages[at..])))
}

/// Split `WRITES | READS` where the writes set the metadata of one scalar each and the rest reads a line
/// comment, a style or an anchor and writes nothing (#10131): the evaluator hands a later stage none
/// of it, so the written document is read again. `None` also where that would not read as yq's own
/// nodes do ([`sets_metadata_of_one_scalar`]), in a document with an alias or a merge key, and in
/// another format than YAML.
#[cold]
#[inline(never)]
pub(super) fn split_metadata_read_after_write<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<(Expr, Expr)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let at = stages
        .iter()
        .position(|stage| !matches!(strip_parens(stage), Expr::MetaAssign { .. }))
        .filter(|at| *at > 0)?;
    let (writes, reads) = stages.split_at(at);
    let reads = pipe_of(reads);
    let splits = jq::walk::contains_builtin(&reads, |b| {
        matches!(b, Builtin::LineComment | Builtin::Style | Builtin::Anchor)
    }) && !jq::walk::any_subexpr(&reads, &mut |e| !reads_alike_when_reindexed(e))
        && transcoded_input().is_none()
        && !cursor.index().is_json_sourced()
        && !cursor.index().has_aliases()
        && !succinctly::yaml::may_hold_merge_keys(cursor)
        && writes
            .iter()
            .all(|write| sets_metadata_of_one_scalar(cursor, write));
    splits.then(|| (pipe_of(writes), reads))
}

/// Whether `e`, apart from what is below it, answers the same over a document and over its own text
/// read again. `line` and `column` do not, and a head or foot comment can move to another node.
/// (`keys` parses as [`Builtin::KeysUnsorted`] in yq mode.)
fn reads_alike_when_reindexed(e: &Expr) -> bool {
    match e {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::Literal(_)
        | Expr::Paren(_)
        | Expr::Optional(_)
        | Expr::Pipe(_)
        | Expr::Comma(_)
        | Expr::Array(_)
        | Expr::Compare { .. }
        | Expr::And(..)
        | Expr::Or(..)
        | Expr::Not => true,
        Expr::Builtin(b) => matches!(
            b,
            Builtin::LineComment
                | Builtin::Style
                | Builtin::Anchor
                | Builtin::Tag
                | Builtin::Key
                | Builtin::PathNoArg
                | Builtin::Length
                | Builtin::KeysUnsorted
                | Builtin::Select(_)
                | Builtin::Map(_)
                | Builtin::WithEntries(_)
        ),
        _ => false,
    }
}

/// Whether `write` is `PATH SLOT = "text"` on one scalar of the document, and prints as YAML that reads
/// back with that metadata and no other change: a line comment of one line, `double` or `single` on a
/// printable string without a tag (a quoted `1` would read as a string), or a plain anchor name.
fn sets_metadata_of_one_scalar<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    write: &Expr,
) -> bool {
    let Expr::MetaAssign {
        target,
        slot,
        value,
        is_update: false,
    } = strip_parens(write)
    else {
        return false;
    };
    let Expr::Literal(Literal::String(text)) = strip_parens(value) else {
        return false;
    };
    let text: &str = text.as_ref();
    if static_nav_steps(target).is_none_or(|steps| steps.is_empty()) {
        return false;
    }
    let GenericResult::OneCursor(node) = eval_with_cursor_using::<YqSemantics, _>(target, cursor)
    else {
        return false;
    };
    if matches!(node.value(), YamlValue::Mapping(_) | YamlValue::Sequence(_)) {
        return false;
    }
    match slot {
        MetaSlot::LineComment => {
            !text.contains(char::is_control) && text.trim() == text && !text.starts_with('#')
        }
        MetaSlot::Style => {
            let printable = |s: &str| s.bytes().all(|b| matches!(b, b' '..=b'~'));
            matches!(text, "double" | "single")
                && DocumentCursor::explicit_tag(&node).is_none()
                && matches!(
                    generic_to_owned_cursor::<YqSemantics, _>(&node),
                    Ok(OwnedValue::String(s)) if printable(s.as_ref())
                )
                && matches!(
                    cursor_answers(cursor, &[target.as_ref()], Builtin::Tag).as_deref(),
                    Some([OwnedValue::String(tag)]) if tag == "!!str"
                )
        }
        MetaSlot::Anchor => !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric()),
        _ => false,
    }
}

/// Whether `expr` contains a `map(...)` whose body holds a non-`KeyName` metadata write (#7069).
pub(super) fn has_map_meta_assign(expr: &Expr) -> bool {
    jq::walk::any_subexpr_outside_omit_keys(
        expr,
        &mut |e| matches!(e, Expr::Builtin(Builtin::Map(body)) if count_meta_assigns(body) > 0),
    )
}
