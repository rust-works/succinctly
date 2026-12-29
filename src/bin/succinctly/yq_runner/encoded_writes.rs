//! The YAML text a write stores of a value it built, reshaped or edited (#6933).
//!
//! `to_yaml` and `@yaml` keep the presentation of what they encode when they end the program, where
//! the runner evaluates what stands before them with its presentation tree. On the right of a write
//! (`.k = (.m | pick(["a"]) | to_yaml)`), or behind another write (`.m.a = 1 | .k = (.m | to_yaml)`),
//! the evaluator holds a value without one. The text is made here as it is at the end of a program,
//! and the write is given it as a literal.

use super::*;

/// The most encoded writes answered in one program: each evaluates the stages before it again.
const MAX_ENCODED_WRITES: usize = 8;

/// The node a write encodes as YAML: `PATH = (SOURCE | to_yaml)` or `PATH |= (FILTER | to_yaml)`.
struct EncodedWrite {
    /// What is encoded, read from the document's root.
    source: Expr,
    indent: usize,
}

impl EncodedWrite {
    fn of(stage: &Expr) -> Option<Self> {
        let (target, value) = match strip_parens(stage) {
            Expr::Assign { value, .. } => (None, value),
            Expr::Update { path, filter } if static_nav_steps(path).is_some() => {
                (Some(&**path), filter)
            }
            _ => return None,
        };
        let value = strip_parens(value);
        let (source, indent) = match (value, target) {
            // `PATH |= to_yaml`
            (Expr::Format(FormatType::Yaml | FormatType::YqYaml(_)), Some(target)) => {
                let whole = Expr::Pipe(vec![target.clone(), value.clone()].into());
                let (source, indent, _) = split_yaml_encoder(&whole)?;
                (source, indent)
            }
            _ => {
                let (source, indent, line_break) = split_yaml_encoder(value)?;
                // `tostring` writes a double-quoted string, which a literal is not.
                if !line_break {
                    return None;
                }
                let source = match target {
                    Some(target) => Expr::Pipe(vec![target.clone(), source].into()),
                    None => source,
                };
                (source, indent)
            }
        };
        Some(Self { source, indent })
    }

    /// The text of the one container `source` answers after `before`, the stages in front of the
    /// write. `None` for any other answer, which the evaluator encodes as it always has.
    fn text<W: AsRef<[u64]> + Clone>(
        &self,
        cursor: YamlCursor<'_, W>,
        before: &[Expr],
    ) -> Result<Option<String>> {
        let mut scratch = ErrorSink::silent();
        let results = if before.is_empty() {
            evaluate_yaml_cursor_in_document(
                cursor,
                &self.source,
                &mut scratch,
                true,
                false,
                false,
            )?
        } else {
            let stages: Vec<&Expr> = before.iter().collect();
            let docs = evaluate_yaml_cursor_in_document(
                cursor,
                &pipe_of(&stages),
                &mut scratch,
                true,
                false,
                false,
            )?;
            if docs.len() != 1 || scratch.report_count() != 0 || scratch.halted().is_some() {
                return Ok(None);
            }
            let flags = AliasEvalFlags {
                need_comments: true,
                strip_style: false,
                sort_keys: false,
            };
            eval_tail_over_docs(docs, &self.source, &mut scratch, flags, 0)?
        };
        if scratch.report_count() != 0 || scratch.halted().is_some() {
            return Ok(None);
        }
        Ok(match results.as_slice() {
            [(value @ (OwnedValue::Array(_) | OwnedValue::Object(_)), tree)] => {
                Some(format_yaml_value_from_tree(value, tree, self.indent, true))
            }
            _ => None,
        })
    }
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

/// `expr`, a pipe of writes, with the text of each value a stage encodes as YAML made with the
/// value's presentation (see the module's documentation); `None` where no stage needs it.
///
/// Not for a document with an alias or a merge key, where a node encoded on its own can name an
/// anchor outside it, nor for a program with an effect or that reads another document, which
/// evaluating the stages again would repeat.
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
    let encoded: Vec<(usize, EncodedWrite)> = parts
        .iter()
        .enumerate()
        .take_while(|(_, stage)| is_plain_write_stage(stage))
        .filter_map(|(at, stage)| Some((at, EncodedWrite::of(stage)?)))
        .filter(|(at, write)| *at > 0 || static_nav_steps(&write.source).is_none())
        .take(MAX_ENCODED_WRITES)
        .collect();
    let Some((first, _)) = encoded.first() else {
        return Ok(None);
    };
    let index = cursor.index();
    if index.is_json_sourced()
        || index.has_aliases()
        || succinctly::yaml::may_hold_merge_keys(cursor)
        || (!index.may_hold_presentation(cursor.text(), cursor.bp_position())
            && parts[..*first]
                .iter()
                .all(|stage| count_meta_assigns(stage) == 0))
        || condition_has_effect(expr)
        || calls_a_def(expr)
        || reads_another_document(expr)
        || tail_reads_stream_context(expr)
        || writes_alias(expr)
    {
        return Ok(None);
    }
    // These evaluations print nothing, so they record no origins of results.
    let _pause_origins = PauseDomOrigins::enter();
    let mut stages: Vec<Expr> = parts.into_iter().cloned().collect();
    let mut changed = false;
    for (at, write) in encoded {
        // A stage left as it is would be tried again by every evaluation that has it in front.
        let Some(text) = write.text(cursor, &stages[..at])? else {
            break;
        };
        stages[at] = with_text(&stages[at], text);
        changed = true;
    }
    Ok(changed.then(|| match stages.len() {
        1 => stages.remove(0),
        _ => Expr::Pipe(stages.into()),
    }))
}
