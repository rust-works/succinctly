//! The YAML text a write stores of a value it built, reshaped or edited (#6933).
//!
//! `to_yaml` and `@yaml` keep the presentation of what they encode when they end the program, where
//! the runner evaluates what stands before them with its presentation tree. On the right of a write
//! (`.k = (.m | pick(["a"]) | to_yaml)`), or behind another write (`.m.a = 1 | .k = (.m | to_yaml)`),
//! the evaluator holds a value without one.
//!
//! The write is evaluated as it stands first, and what it stored decides. The text is made a second
//! time, as it is at the end of a program, and takes the first one's place only where both read back
//! as the same data. The second evaluation is not the first: yq reads an absent key as nothing on
//! the right of a write, and `=` creates its target before it reads. So it is never trusted for a
//! value, only for how the value is written.

use super::*;

/// The most encoded writes a program may hold: each evaluates the stages before it again. All the
/// writes of a program with more keep the evaluator's text.
const MAX_ENCODED_WRITES: usize = 8;

/// `PATH = (SOURCE | to_yaml)` or `PATH |= (FILTER | to_yaml)`, at a fixed position.
struct EncodedWrite<'e> {
    target: &'e Expr,
    /// What is encoded, read from the document's root.
    source: Expr,
    indent: usize,
}

impl<'e> EncodedWrite<'e> {
    fn of(stage: &'e Expr) -> Option<Self> {
        let (target, value, updates) = match strip_parens(stage) {
            Expr::Assign { path, value } => (&**path, strip_parens(value), false),
            Expr::Update { path, filter } => (&**path, strip_parens(filter), true),
            _ => return None,
        };
        let whole = match value {
            Expr::Pipe(_) if !updates => value.clone(),
            Expr::Pipe(_) | Expr::Format(_) if updates => {
                let mut stages = vec![target];
                flatten_plain_pipe(value, &mut stages);
                pipe_of(&stages)
            }
            _ => return None,
        };
        // `tostring` writes a double-quoted string, which a literal is not.
        let (source, indent, _) = split_yaml_encoder(&whole).filter(|(_, _, line)| *line)?;
        static_nav_steps(target)?;
        Some(Self {
            target,
            source,
            indent,
        })
    }

    /// The string `doc` holds at the target.
    fn stored<'v>(&self, doc: &'v OwnedValue) -> Option<&'v str> {
        let steps = static_nav_steps_in(self.target, Some(doc))?;
        match owned_value_at(doc, &meta_path_of(&steps))? {
            OwnedValue::String(text) => Some(text.as_str()),
            _ => None,
        }
    }
}

/// The text to store for `write`, which is `stage`, after the stages `before`; `None` where the
/// evaluator's own is to stay.
fn styled_text<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    before: &[Expr],
    stage: &Expr,
    write: &EncodedWrite<'_>,
) -> Result<Option<String>> {
    let mut scratch = ErrorSink::silent();
    let mut parts: Vec<&Expr> = before.iter().collect();
    let prefix = if parts.is_empty() {
        Expr::Identity
    } else {
        pipe_of(&parts)
    };
    parts.push(stage);
    // Not through `evaluate_yaml_cursor_in_document`, which would come back here.
    let after = evaluate_yaml_cursor_core(
        cursor,
        &pipe_of(&parts),
        &mut scratch,
        false,
        false,
        false,
        CoreRoute::inner(None),
    )?;
    let docs = evaluate_yaml_cursor_in_document(cursor, &prefix, &mut scratch, true, false, false)?;
    let ([(after, _)], [(earlier, _)]) = (after.as_slice(), docs.as_slice()) else {
        return Ok(None);
    };
    if scratch.report_count() != 0 || scratch.halted().is_some() {
        return Ok(None);
    }
    // A string that stood there already may be one the write left alone.
    let Some(stored) = write
        .stored(after)
        .filter(|text| write.stored(earlier) != Some(*text))
    else {
        return Ok(None);
    };
    let results = if before.is_empty() {
        evaluate_yaml_cursor_in_document(cursor, &write.source, &mut scratch, true, false, false)?
    } else {
        let flags = AliasEvalFlags {
            need_comments: true,
            strip_style: false,
            sort_keys: false,
        };
        eval_tail_over_docs(docs, &write.source, &mut scratch, flags, 0)?
    };
    if scratch.report_count() != 0 || scratch.halted().is_some() {
        return Ok(None);
    }
    let [(value @ (OwnedValue::Array(_) | OwnedValue::Object(_)), tree)] = results.as_slice()
    else {
        return Ok(None);
    };
    let text = format_yaml_value_from_tree(value, tree, write.indent, true);
    Ok((!ends_in_comment_line(&text) && same_data(&text, stored)).then_some(text))
}

/// Whether the last line of `text` is a comment at its margin. There it may be one that stands
/// below the whole container (`# end of file`), which yq leaves out of what `pick`, `*` or
/// `map_values` makes of the container and the presentation tree carries along.
fn ends_in_comment_line(text: &str) -> bool {
    text.lines()
        .rfind(|line| !line.trim().is_empty())
        .is_some_and(|line| line.starts_with('#'))
}

/// Whether two YAML texts each hold one document, of the same data in the same order. Spellings
/// count (`1.0` is not `1`), and so does whether a key is a string.
fn same_data(a: &str, b: &str) -> bool {
    fn read(text: &str) -> Option<ResultWithComments> {
        let bytes = text.as_bytes();
        let index = YamlIndex::build_yq(bytes).ok()?;
        let root = index.root(bytes);
        let YamlValue::Sequence(docs) = root.value() else {
            return None;
        };
        let (doc, rest) = docs.uncons_cursor()?;
        if rest.uncons_cursor().is_some() {
            return None;
        }
        let value = doc.value();
        to_owned_with_comments::<_, YqSemantics>(&value, Some(&doc)).ok()
    }
    /// The keys of `value`, the value of both trees. No deeper than `identical` has walked it.
    fn same_keys(value: &OwnedValue, a: &CommentTree, b: &CommentTree) -> bool {
        match value {
            OwnedValue::Object(map) => map.iter().all(|(key, value)| {
                key_reads_as_string(a, key) == key_reads_as_string(b, key)
                    && same_keys(value, a.field(key), b.field(key))
            }),
            OwnedValue::Array(items) => items
                .iter()
                .enumerate()
                .all(|(at, value)| same_keys(value, a.at_index(at), b.at_index(at))),
            _ => true,
        }
    }
    let (Some((a, a_tree)), Some((b, b_tree))) = (read(a), read(b)) else {
        return false;
    };
    a.identical(&b) && same_keys(&a, &a_tree, &b_tree)
}

/// `stage`, a write [`EncodedWrite::of`] reads, with `text` for what it encodes. A write inside the
/// right side still runs: it changes the document too, as in yq.
fn with_text(stage: &Expr, text: String) -> Expr {
    let spliced = |value: &Expr| {
        let text = Expr::Literal(Literal::String(text.into()));
        Box::new(if holds_write(value) {
            Expr::Paren(Box::new(Expr::Pipe(vec![value.clone(), text].into())))
        } else {
            text
        })
    };
    match strip_parens(stage) {
        Expr::Assign { path, value } => Expr::Assign {
            path: path.clone(),
            value: spliced(value),
        },
        Expr::Update { path, filter } => Expr::Update {
            path: path.clone(),
            filter: spliced(filter),
        },
        other => other.clone(),
    }
}

/// Whether evaluating `expr` twice may answer differently, repeat an effect, or read a position in
/// the input that a written document does not have.
fn must_run_once(expr: &Expr) -> bool {
    condition_has_effect(expr)
        || calls_a_def(expr)
        || reads_another_document(expr)
        || tail_reads_stream_context(expr)
        || jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::Now | Builtin::Shuffle))
}

/// `expr`, a pipe of writes, with the text of each value a stage encodes as YAML made with the
/// value's presentation (see the module's documentation); `None` where no stage needs it.
///
/// Not for a document with an alias or a merge key, where a node encoded on its own can name an
/// anchor outside it, and not behind a write of a node's metadata (`style =`).
#[inline]
pub(super) fn with_encoded_texts<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Result<Option<Expr>> {
    if !matches!(
        expr,
        Expr::Pipe(_) | Expr::Paren(_) | Expr::Assign { .. } | Expr::Update { .. }
    ) {
        return Ok(None);
    }
    with_encoded_texts_in(cursor, expr)
}

#[inline(never)]
fn with_encoded_texts_in<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Result<Option<Expr>> {
    let mut parts = Vec::new();
    flatten_plain_pipe(expr, &mut parts);
    // The first write encoding a node as it stands reads it from the document already.
    let encoded: Vec<(usize, EncodedWrite<'_>)> = parts
        .iter()
        .enumerate()
        .take_while(|(_, stage)| is_plain_write_stage(stage) && count_meta_assigns(stage) == 0)
        .filter_map(|(at, stage)| Some((at, EncodedWrite::of(stage)?)))
        .filter(|(at, write)| *at > 0 || static_nav_steps(&write.source).is_none())
        .collect();
    let index = cursor.index();
    if encoded.is_empty()
        || encoded.len() > MAX_ENCODED_WRITES
        || index.is_json_sourced()
        || index.has_aliases()
        || succinctly::yaml::may_hold_merge_keys(cursor)
        || !index.may_hold_presentation(cursor.text(), cursor.bp_position())
        || must_run_once(expr)
    {
        return Ok(None);
    }
    // These evaluations print nothing, so they record no origins of results.
    let _pause_origins = PauseDomOrigins::enter();
    let mut stages: Vec<Expr> = parts.iter().map(|stage| (*stage).clone()).collect();
    let mut changed = false;
    for (at, write) in &encoded {
        // A stage left as it is would be tried again by every evaluation that has it in front.
        let Some(text) = styled_text(cursor, &stages[..*at], parts[*at], write)? else {
            break;
        };
        stages[*at] = with_text(parts[*at], text);
        changed = true;
    }
    Ok(changed.then(|| match stages.len() {
        1 => stages.remove(0),
        _ => Expr::Pipe(stages.into()),
    }))
}
