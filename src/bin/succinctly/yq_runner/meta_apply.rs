//! Applying resolved metadata writes to a result's value and presentation tree.

use super::*;

/// How a metadata write is spelled, and what its document holds (#8141).
#[derive(Clone, Copy)]
pub(super) struct MetaWriteForm<'t> {
    /// The document's presentation tree (#9313).
    pub(super) aliases: Option<&'t CommentTree>,
    /// Live cursor evaluator for `(... | select(f)) style = "x"` (#7069).
    pub(super) cursor_eval: Option<CursorEval<'t>>,
    pub(super) positions: &'t SharedNodes,
    /// `|=` rather than `=`.
    pub(super) update: bool,
    /// The document holds no alias, explicit tag or merge key, so the value this pass evaluates
    /// over holds its nodes as they are: no alias read as its anchor's value, and no `!foo 5` read
    /// as an untagged `5` (whose `tag` yq reads as `!foo`).
    pub(super) own_nodes: bool,
}

/// The value nodes a target that ends in `...` visits, as a target of its own: `.a | ...` is
/// `.a | ..` (#7069), and so is `.a | ... | .`. `None` for any other target.
pub(super) fn values_under_dots(target: &Expr) -> Option<Expr> {
    match target {
        Expr::Paren(inner) => values_under_dots(inner),
        Expr::RecursiveDescentWithKeys => Some(Expr::RecursiveDescent),
        Expr::Pipe(stages) => {
            let (last, prefix) = stages.split_last()?;
            if matches!(strip_parens(last), Expr::Identity) {
                return values_under_dots(&Expr::pipe(prefix.to_vec()));
            }
            let mut stages = prefix.to_vec();
            stages.push(values_under_dots(last)?);
            Some(Expr::pipe(stages))
        }
        _ => None,
    }
}

/// Whether `target` ends in `...` followed by one or more `select(...)`/`.` stages (#7069).
pub(super) fn dots_select_branch(target: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(target, &mut stages);
    let sel = |s: &&Expr| matches!(strip_parens(s), Expr::Builtin(Builtin::Select(_)));
    stages
        .iter()
        .rposition(|s| matches!(strip_parens(s), Expr::RecursiveDescentWithKeys))
        .is_some_and(|pos| {
            let tail = &stages[pos + 1..];
            tail.iter().any(sel)
                && tail
                    .iter()
                    .all(|s| sel(s) || matches!(strip_parens(s), Expr::Identity))
        })
}

/// Whether writing `value` to `slot` clears a comment: a comment slot and the literal `""`.
fn clears_comments(slot: WritableSlot, value: &Expr) -> bool {
    matches!(
        slot,
        WritableSlot::LineComment
            | WritableSlot::HeadComment
            | WritableSlot::FootComment
            | WritableSlot::Comments
    ) && matches!(strip_parens(value), Expr::Literal(Literal::String(text)) if text.is_empty())
}

/// The node at `steps` among the comments of yq's XML decoder.
fn xml_decoder_node<'n>(
    root: &'n mut jq::XmlCommentNode,
    steps: &[TreeStep<'_>],
) -> Option<&'n mut jq::XmlCommentNode> {
    let mut node = root;
    for step in steps {
        node = match (step, &mut node.members) {
            (TreeStep::Key(key), jq::XmlCommentMembers::Map(entries)) => {
                &mut entries.iter_mut().find(|e| e.key == *key)?.value
            }
            (TreeStep::Index(i), jq::XmlCommentMembers::Seq(items)) => items.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(node)
}

/// Write `text`, as the program spelled it, to the comments of yq's XML decoder that `slot` names (#10245).
///
/// A document read with `-p xml` and written with `-o xml` takes its comments from there and not from the
/// presentation tree (#7212). `path` leads to the node, or to the member whose key it is (`on_key`).
fn write_xml_decoder_comment(path: &[MetaPathStep], on_key: bool, slot: WritableSlot, text: &str) {
    use WritableSlot::{Comments, FootComment, HeadComment, KeyLineComment, LineComment};
    let writes_head = matches!(slot, HeadComment | Comments);
    let writes_line = matches!(slot, LineComment | KeyLineComment | Comments);
    let writes_foot = matches!(slot, FootComment | Comments);
    if !(writes_head || writes_line || writes_foot) {
        return;
    }
    jq::edit_xml_decoder_comments(&mut |root| {
        let steps = tree_steps_of(path);
        let found = if on_key {
            let Some((TreeStep::Key(key), parent)) = steps.split_last() else {
                return; // patchcov: coverage tolerate-line reason="unreachable: a key-node write names a member, so its last step is a key (#2796)"
            };
            match xml_decoder_node(root, parent).map(|node| &mut node.members) {
                Some(jq::XmlCommentMembers::Map(entries)) => entries
                    .iter_mut()
                    .find(|e| e.key == *key)
                    .map(|e| (&mut e.head, &mut e.line, &mut e.foot)),
                _ => None,
            }
        } else {
            xml_decoder_node(root, &steps).map(|n| (&mut n.head, &mut n.line, &mut n.foot))
        };
        let Some((head, line, foot)) = found else {
            return;
        };
        for (writes, held) in [
            (writes_head, head),
            (writes_line, line),
            (writes_foot, foot),
        ] {
            if writes {
                text.clone_into(held);
            }
        }
    });
}

/// Forget what yq's XML decoder attached below each node `program` replaces with a literal
/// (`.a = {"b": 3}`, #10245): the node keeps its own comments, and its new members have none.
pub(super) fn forget_replaced_xml_comments(program: &Expr) {
    let mut stages = Vec::new();
    flatten_plain_pipe(program, &mut stages);
    for stage in stages {
        let (Expr::Assign { path, value }
        | Expr::Update {
            path,
            filter: value,
        }) = strip_parens(stage)
        else {
            continue;
        };
        // `.` has no steps of its own, which `static_nav_steps` declines.
        let steps = match strip_parens(path) {
            Expr::Identity => Some(Vec::new()),
            path => static_nav_steps(path),
        };
        let Some(steps) = steps.filter(|_| is_closed_literal(value)) else {
            continue;
        };
        jq::edit_xml_decoder_comments(&mut |root| {
            if let Some(node) = xml_decoder_node(root, &steps) {
                node.members = jq::XmlCommentMembers::None;
            }
        });
    }
}

/// The key nodes of each mapping among the nodes `found`, as `...` visits them (#2796).
fn member_keys(
    found: &[(Vec<MetaPathStep>, bool)],
    current: &OwnedValue,
) -> Vec<(Vec<MetaPathStep>, bool)> {
    let mut keys = Vec::new();
    for (path, _) in found {
        if let Some(OwnedValue::Object(obj)) = owned_value_at(current, path) {
            for key in obj.keys() {
                let mut member = path.clone();
                member.push(MetaPathStep::Key(key.to_owned()));
                keys.push((member, true));
            }
        }
    }
    keys
}

type KeyStyles = BTreeMap<Vec<MetaPathStep>, (Option<Vec<String>>, bool)>;

/// Resolve cursor `path` steps, keeping non-decimal integer keys and refusing ambiguity (#7069).
#[cold]
#[inline(never)]
fn resolve_dots_path(
    steps: &[OwnedValue],
    current: &OwnedValue,
) -> Result<Option<Vec<MetaPathStep>>, EvalError> {
    let mut out = Vec::with_capacity(steps.len());
    for step in steps {
        if let (OwnedValue::Int(n), Some(OwnedValue::Object(map))) =
            (step, owned_value_at(current, &out))
        {
            let mut matched = map.keys().filter(|k| {
                !matches!(map.key_note(k), Some(KeyNote::Str))
                    && matches!(resolve_plain_yq(k), ResolvedScalar::Int(v) if v == *n)
            });
            if let Some(first) = matched.next() {
                if matched.next().is_some() {
                    return Err(keys_style_unsupported("an ambiguous integer key spelling"));
                }
                out.push(MetaPathStep::Key(first.to_owned()));
                continue;
            }
        }
        let cur = owned_value_at(current, &out).unwrap_or(&OwnedValue::Null);
        let Some(mut one) = meta_path_from_value(&OwnedValue::array_from(vec![step.clone()]), cur)
        else {
            return Ok(None); // patchcov: coverage tolerate-line reason="defensive: cursor path steps are valid"
        };
        out.append(&mut one);
    }
    Ok(Some(out))
}

/// Resolve one `(... | select(f))` branch against the live cursor (#7069).
#[cold]
#[inline(never)]
fn resolve_dots_select_branch(
    branch: &Expr,
    form: MetaWriteForm<'_>,
    current: &OwnedValue,
    sink: &mut ErrorSink,
    paths: &mut Vec<(Vec<MetaPathStep>, bool)>,
    key_styles: &mut KeyStyles,
) -> bool {
    let Some(cursor_eval) = form.cursor_eval else {
        let e = keys_style_unsupported("a target whose cursor is not available here");
        sink.report(DiagStyle::Yq, &e, &no_location());
        return false;
    };
    let query = Expr::pipe(vec![
        branch.clone(),
        Expr::Array(Box::new(Expr::Comma(vec![
            Expr::Builtin(Builtin::IsKey),
            Expr::Builtin(Builtin::PathNoArg),
            Expr::If {
                cond: Box::new(Expr::Builtin(Builtin::IsKey)),
                then_branch: Box::new(Expr::Identity),
                else_branch: Box::new(Expr::Literal(Literal::Null)),
            },
        ]))),
    ]);
    let Some(found) = cursor_eval(&query, sink) else {
        return false;
    };
    let found_from = paths.len();
    for item in &found {
        let OwnedValue::Array(pair) = item else {
            continue; // patchcov: coverage tolerate-line reason="defensive: query emits [is_key, path, val]"
        };
        let [OwnedValue::Bool(is_key), OwnedValue::Array(steps), raw_val] = &pair[..] else {
            continue; // patchcov: coverage tolerate-line reason="defensive: query emits [Bool, Array, Value]"
        };
        let n = steps.len().saturating_sub(usize::from(*is_key));
        let mut resolved = match resolve_dots_path(&steps[..n], current) {
            Ok(Some(p)) => p,
            Ok(None) => continue, // patchcov: coverage tolerate-line reason="defensive: cursor path is valid"
            Err(e) => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                return false;
            }
        };
        if *is_key {
            let key = match (raw_val, steps.last()) {
                (OwnedValue::NumberLiteral(NumberRepr::Int(_), lit), _) => lit.to_string(),
                (_, Some(OwnedValue::String(s))) => s.to_string(),
                _ => continue, // patchcov: coverage tolerate-line reason="defensive: key path ends in key string"
            };
            let entry = key_styles
                .entry(form.positions.node_at(resolved, current))
                .or_insert_with(|| (Some(Vec::new()), false));
            if let Some(keys) = entry.0.as_mut().filter(|keys| !keys.contains(&key)) {
                keys.push(key);
            }
        } else if matches!(resolved.last(), Some(MetaPathStep::Key(k)) if k == "<<")
            && owned_value_at(current, &resolved).is_none()
        {
            resolved.pop();
            key_styles
                .entry(form.positions.node_at(resolved, current))
                .or_insert_with(|| (Some(Vec::new()), false))
                .1 = true;
        } else {
            paths.push((resolved, false));
        }
    }
    if !form.positions.is_empty() {
        let own = form
            .positions
            .own_nodes(paths.split_off(found_from), current);
        paths.extend(own);
    }
    true
}

/// Resolve one `Expr::MetaAssign` stage against `current`, the document it
/// runs on, pushing one [`ResolvedMetaWrite`] per candidate onto `out`.
/// Returns `false` (after reporting via `sink`) only on a genuine
/// validation failure -- see [`resolve_meta_assign_writes`] for the
/// non-failures.
pub(super) fn resolve_one_meta_assign(
    target: &Expr,
    slot: MetaSlot,
    value: &Expr,
    form: MetaWriteForm<'_>,
    current: &OwnedValue,
    sink: &mut ErrorSink,
    out: &mut Vec<ResolvedMetaWrite>,
) -> bool {
    let is_update = form.update;
    let Some(slot) = WritableSlot::of(slot) else {
        return true;
    };

    // `path(TARGET)` names every candidate, creating nothing -- the real
    // evaluation's `TARGET |= .` (see `eval_meta_assign`) is what pads a
    // missing key/index into existence, and it names the same paths.
    //
    // `...` (#2796) names the same value positions `..` does, plus the key node of every
    // mapping member: those are the candidates a clearing write needs for the comments above
    // and below an entry (`# mid\nb: 2`), which yq keeps on the key.
    let bare_dots = matches!(target, Expr::RecursiveDescentWithKeys);
    // `(PATH | key)` addresses the key node of the member `PATH` names (#2796).
    let key_prefix = target.key_node_prefix();
    // A union of targets (`((.a | key), .b)`), including one inside a pipe
    // (`(.m | (., {"a": 1}.a))`, `((.n, {"a": 1}.a) | .)`, `(.n, ({"a": 1}, {"a": 2}).a)`),
    // takes each branch on its own (#6792, #9314).
    let branches = jq::yq_meta_target_branches(target);
    // `... style = "x"`, `(.a | ...) style = "x"`, `(.b, ...) style = "x"` and
    // `(... | select(f)) style = "x"` restyle the keys of each mapping `...` visits (#7069).
    let restyles_keys = matches!(slot, WritableSlot::Style)
        && branches
            .iter()
            .any(|b| values_under_dots(b).is_some() || dots_select_branch(b));
    let with_keys = bare_dots || restyles_keys;
    // `(.a | ...) comments = ""`, `with(.a; ... comments = "")` and `(.b, ...) comments = ""` clear
    // the keys below each `...` too, which hold the comments above and below an entry (#10176).
    let clears_keys = !bare_dots
        && clears_comments(slot, value)
        && branches.iter().any(|b| values_under_dots(b).is_some());
    let mixed_keys = key_prefix.is_none()
        && branches.len() > 1
        && branches
            .iter()
            .any(|branch| branch.key_node_prefix().is_some());
    if ((bare_dots && !restyles_keys) || key_prefix.is_some() || mixed_keys)
        && matches!(
            slot,
            WritableSlot::Style
                | WritableSlot::Anchor
                | WritableSlot::Explode
                | WritableSlot::Alias
                | WritableSlot::Tag
        )
    {
        // Their key-node counterparts (a quoted key, an `&anchor` on a key, a tag on a key) are not modelled for
        // a write, and applying them to the value node would be wrong rather than missing.
        sink.report(
            DiagStyle::Yq,
            &EvalError::new(
                "`...` and `(PATH | key)` are only supported with the comment slots (#2796)",
            ),
            &no_location(),
        );
        return false;
    }
    if restyles_keys && form.update && !is_closed_literal(value) {
        // The right side would be read on each key node, which the key's text does not stand for.
        sink.report(
            DiagStyle::Yq,
            &keys_style_unsupported("`|=` with a right side that is not a literal"),
            &no_location(),
        );
        return false;
    }
    // A key target keeps the members only: the key of a sequence item is its index, not a node.
    let key_target = key_prefix.is_some() || mixed_keys;
    let mut paths: Vec<(Vec<MetaPathStep>, bool)> = Vec::new();
    let mut key_styles: KeyStyles = BTreeMap::new();
    let mut built_targets: Vec<OwnedValue> = Vec::new();
    let mut saw_built_branch = false;
    for branch in &branches {
        if restyles_keys && dots_select_branch(branch) {
            if !resolve_dots_select_branch(branch, form, current, sink, &mut paths, &mut key_styles)
            {
                return false;
            }
            continue;
        }
        let branch_prefix = (!with_keys).then(|| branch.key_node_prefix()).flatten();
        let under_dots = (with_keys || clears_keys)
            .then(|| values_under_dots(branch))
            .flatten();
        let path_target = if let Some(values) = &under_dots {
            values.clone()
        } else if let Some(prefix) = &branch_prefix {
            prefix.clone()
        } else {
            branch.clone()
        };
        let path_expr = Expr::Builtin(Builtin::Path(Box::new(path_target)));
        // A branch that cannot be evaluated leaves the whole target unresolved: the real
        // evaluation reports it, and nothing is written for the rest.
        let Some(found) = evaluate_input_quiet(current, &path_expr) else {
            // #9293, #9314: a branch the filter built (`{"a": 1}.a`) has a value and no path.
            // It is no node of the document, so yq writes the other branches and still checks
            // the right-hand side against it.
            if let Some(values) = evaluate_input_quiet(current, branch) {
                saw_built_branch = true;
                built_targets.extend(values);
                continue;
            }
            return true;
        };
        let is_key = branch_prefix.is_some();
        if found.is_empty() && !with_keys && !is_key {
            // #9314: `path()` skips terminal untracked values (`"x"`, `{"a": 1}`) in yq mode,
            // so an empty path list may still hold built targets whose right-hand side yq checks.
            if let Some(values) = evaluate_input_quiet(current, branch) {
                if !values.is_empty()
                    || jq::walk::any_subexpr(branch, &mut |e| {
                        matches!(e, Expr::Array(_) | Expr::Object(_))
                    })
                {
                    saw_built_branch = true;
                    built_targets.extend(values);
                }
            }
            continue;
        }
        let found_from = paths.len();
        paths.extend(
            found
                .iter()
                .filter_map(|p| meta_path_from_value(p, current))
                .filter(|path| !is_key || matches!(path.last(), Some(MetaPathStep::Key(_))))
                .map(|path| (path, is_key)),
        );
        if (restyles_keys || clears_keys) && under_dots.is_some() {
            if clears_keys {
                let keys = member_keys(&paths[found_from..], current);
                paths.extend(keys);
            }
            if !form.positions.is_empty() {
                let own = form
                    .positions
                    .own_nodes(paths.split_off(found_from), current);
                paths.extend(own);
            }
            // `restyles_keys` and `clears_keys` name different slots, so never both.
            if clears_keys {
                continue;
            }
            for (path, _) in &paths[found_from..] {
                if matches!(owned_value_at(current, path), Some(OwnedValue::Object(_))) {
                    key_styles.insert(form.positions.node_at(path.clone(), current), (None, true));
                }
            }
        }
    }
    paths.extend(key_styles.keys().map(|path| (path.clone(), true)));
    if paths.is_empty() {
        if saw_built_branch && !with_keys {
            return validate_built_meta_targets(slot, value, form, &built_targets, current, sink);
        }
        return is_update
            || key_target
            || (with_keys && !restyles_keys)
            || !raise_meta_assign_without_target(slot, value, current, sink);
    }
    if bare_dots && !restyles_keys {
        let keys = member_keys(&paths, current);
        paths.extend(keys);
    }

    // #9414, #9464: a target under an alias or merged via `<<: *x` is the anchor's node, once
    // however many paths reach it, with the last text. `explode` makes it a node of its own.
    let shared_redirect = !form.positions.is_empty() && !matches!(slot, WritableSlot::Explode);
    if shared_redirect {
        for (path, _) in &mut paths {
            *path = form.positions.node_at(core::mem::take(path), current);
        }
    }

    // Every slot coerces its right-hand side to text first, never requiring
    // a string outright (live-verified against pinned yq: `.a style = 5` =>
    // `unknown style 5`, `.a style = true` => `unknown style true`, `.a
    // style = {}` => `unknown style {}` -- always coerced, then checked) -- see
    // `meta_rhs_text` for the right-hand sides that produce no text.
    // #8141: a value target of a slot that takes any text it took once (not a head, foot or
    // `comments` write, whose placement may refuse one, nor a key's line comment), in a document
    // whose nodes this value holds as they are (`MetaWriteForm::own_nodes`: an alias node's `tag`
    // is `""` in yq, a custom-tagged node's its own tag).
    let plain_value_slot = form.own_nodes
        && !key_target
        && !with_keys
        && !clears_keys
        && matches!(
            slot,
            WritableSlot::LineComment
                | WritableSlot::Style
                | WritableSlot::Tag
                | WritableSlot::Anchor
                | WritableSlot::Explode
                | WritableSlot::Alias
        );
    // A `|=` right side that reads a tag reads each target's as yq does where no target is a
    // string ([`meta_rhs_reads_a_tag`]); one that reads none is answered the same either way.
    let tags_exact = !meta_rhs_reads_a_tag(value)
        || paths.iter().all(|(path, on_key)| {
            !*on_key && !matches!(owned_value_at(current, path), Some(OwnedValue::String(_)))
        });
    // There `tag` reads an integer of the value as `!!int`, as yq does; elsewhere as before, where
    // the text it gives could not be placed as yq places it, or (for a `|=`) where the targets the
    // right side gives no node could not carry the text before them as yq does.
    let int_tag = plain_value_slot && (!is_update || tags_exact);
    let _int_tag = int_tag.then(jq::computed_int_tag::enter);
    let reports_before = sink.report_count();
    let mut texts = Vec::with_capacity(paths.len());
    // #10136: a right side that reads comments, styles or anchors asks the document's own nodes,
    // which `current` does not hold, while no write has changed them.
    let own_nodes = form.cursor_eval.filter(|_| {
        plain_value_slot
            && out.is_empty()
            && matches!(
                slot,
                WritableSlot::LineComment | WritableSlot::Style | WritableSlot::Anchor
            )
    });
    if is_update {
        let own = own_nodes.and_then(|eval| metadata_texts(eval, target, value, &paths, sink));
        let paths = match own {
            Some(own) => {
                let each = paths.into_iter().zip(own);
                texts.extend(each.map(|((path, on_key), s)| (path, on_key, s)));
                Vec::new()
            }
            None => paths,
        };
        // `|=` binds `.` to each candidate's own current value -- not the
        // slot's old text (`a: 5 # x` + `.a line_comment |= . + "-suffix"`
        // => `# 5-suffix`, live-verified); a candidate the real evaluation
        // is about to create reads as `null` here, as it does there.
        //
        // #8141: a target the right side gives no node at all keeps yq's text as the target
        // before it set it, `""` before the first, in every slot: `.[] line_comment |= select(.
        // == 5)` over `a: 1` / `b: 5` / `c: 1` writes no comment on `a` and `# 5` on `b` and `c`.
        // Only where that text is placed as any other (`plain_value_slot`, whose targets are
        // named in yq's order), and for a right side that reads the target's value alone
        // ([`meta_rhs_reads_the_value_only`]) and its tags as yq does (`tags_exact`), whose text
        // before it is yq's.
        let carries = int_tag && tags_exact && meta_rhs_reads_the_value_only(value);
        let mut last = String::new();
        for (path, on_key) in paths {
            // A key node's own value is its text (`|=` binds `.` to it).
            let candidate = match (on_key, path.last()) {
                (true, Some(MetaPathStep::Key(key))) => OwnedValue::String(key.as_str().into()),
                _ => owned_value_at(current, &path)
                    .cloned()
                    .unwrap_or(OwnedValue::Null),
            };
            let at = AliasRead {
                // A key is no alias node, whatever its member's value is.
                tree: form.aliases.filter(|_| !on_key),
                base: &path,
            };
            // #9337: a right side that reads where it stands (`.a line_comment |= key`) runs on the
            // target in its document, which the value alone does not say.
            let from_document = (!on_key && jq::needs_path_context(value))
                .then(|| nav_expr_of(&path))
                .flatten()
                .map(|target| Expr::pipe(vec![target, value.clone()]));
            let answer = match &from_document {
                Some(read) => {
                    let at = AliasRead { base: &[], ..at };
                    meta_rhs_answer(current, read, at, sink)
                }
                None => meta_rhs_answer(&candidate, value, at, sink),
            };
            let Some(answer) = answer else {
                return false;
            };
            if sink.report_count() != reports_before {
                return false;
            }
            let s = match answer {
                MetaRhsAnswer::Text(s) if carries => {
                    last.clone_from(&s);
                    s
                }
                MetaRhsAnswer::Text(s) => s,
                MetaRhsAnswer::NoNode if carries => last.clone(),
                MetaRhsAnswer::NoNode => String::new(),
            };
            texts.push((path, on_key, s));
        }
    } else {
        // `=` evaluates its right-hand side once, against the stage's own
        // input; a multi-output right-hand side keeps its first output
        // (`.a line_comment = ("x","y")` => `# x`, live-verified).
        let at = AliasRead {
            tree: form.aliases,
            base: &[],
        };
        let own = own_nodes.and_then(|eval| metadata_text(eval, value, current, sink));
        let Some(s) = own.or_else(|| meta_rhs_text(current, value, at, sink)) else {
            return false;
        };
        if sink.report_count() != reports_before {
            return false;
        }
        texts.extend(
            paths
                .into_iter()
                .map(|(path, on_key)| (path, on_key, s.clone())),
        );
    }

    if shared_redirect {
        let mut last = std::collections::BTreeMap::new();
        for (i, (path, on_key, _)) in texts.iter().enumerate() {
            last.insert((path.clone(), *on_key), i);
        }
        let mut i = 0;
        texts.retain(|(path, on_key, _)| {
            i += 1;
            last.get(&(path.clone(), *on_key)) == Some(&(i - 1))
        });
    }

    // A key node and the document root take a text for a single target only (#2796). The entries
    // of a collection take it for several: each is judged against the comments the document held
    // before the assignment (`apply_set_entry`), which is what lets a head one target leaves on
    // the next key stand beside that key's own write.
    let single_target = texts.len() == 1;
    // Key nodes keep their comments on their own member, so several of them do not interact
    // (#6792); a key among value targets does (the next key's head is a value's head), which is
    // refused.
    let only_keys = texts.iter().all(|(_, on_key, _)| *on_key);
    let batch = out.len();
    let document = AliasRead {
        tree: form.aliases,
        base: &[],
    };
    for (path, on_key, s) in texts {
        // A key node's trailing comment is the key line's own, not the value's: only the
        // clearing form reaches it (#2796), through the same effect the other slots clear with.
        let slot = if on_key && matches!(slot, WritableSlot::LineComment) {
            WritableSlot::KeyLineComment
        } else {
            slot
        };
        write_xml_decoder_comment(&path, on_key, slot, &s);
        let effect = match slot {
            WritableSlot::HeadComment
            | WritableSlot::FootComment
            | WritableSlot::Comments
            | WritableSlot::KeyLineComment => {
                // A key node takes a text (#2796): its head above the key, its line comment on the
                // key's line and its foot below the entry, which is what the entry's own lines are.
                if key_target && (single_target || only_keys) && on_key && !s.is_empty() {
                    let keyword = match slot {
                        WritableSlot::HeadComment => "head_comment",
                        WritableSlot::FootComment => "foot_comment",
                        WritableSlot::LineComment | WritableSlot::KeyLineComment => "line_comment",
                        _ => "comments",
                    };
                    let Some(text) = meta_comment_text(&s) else {
                        sink.report(
                            DiagStyle::Yq,
                            &EvalError::new(format!(
                                "{keyword} = ... is not yet supported for a text made of newlines \
                                 alone on a key node (#2796)"
                            )),
                            &no_location(),
                        );
                        return false;
                    };
                    let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
                    let head = matches!(slot, WritableSlot::HeadComment | WritableSlot::Comments);
                    let foot = matches!(slot, WritableSlot::FootComment | WritableSlot::Comments);
                    let line = matches!(
                        slot,
                        WritableSlot::Comments
                            | WritableSlot::LineComment
                            | WritableSlot::KeyLineComment
                    );
                    out.push(ResolvedMetaWrite {
                        batch,
                        path,
                        on_key,
                        effect: MetaEffect::SetKey {
                            head: head.then(|| lines.clone()),
                            foot: foot.then_some(lines),
                            line: line.then_some(text),
                        },
                    });
                    continue;
                }
                // The document root takes a text (#2796): yq prints its head above the document
                // and its foot below, wherever the document's own entries put theirs. Any other
                // node's depends on go-yaml's emitter state.
                let text = meta_comment_text(&s);
                let sets_root = text.is_some()
                    && single_target
                    && !on_key
                    && path.is_empty()
                    && !matches!(slot, WritableSlot::KeyLineComment);
                if let (true, Some(text)) = (sets_root, text) {
                    let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
                    let head = matches!(slot, WritableSlot::HeadComment | WritableSlot::Comments);
                    let foot = matches!(slot, WritableSlot::FootComment | WritableSlot::Comments);
                    out.push(ResolvedMetaWrite {
                        batch,
                        path,
                        on_key,
                        effect: MetaEffect::SetRoot {
                            head: head.then(|| lines.clone()),
                            foot: foot.then_some(lines),
                            line: matches!(slot, WritableSlot::Comments).then_some(text),
                        },
                    });
                    continue;
                }
                // A mapping value or sequence item takes a text too (#2796); where it
                // lands, and whether the surrounding comments allow it, is decided against the
                // result's comment tree when the write is applied.
                let sets_entry = !s.is_empty()
                    && !on_key
                    && !path.is_empty()
                    && !matches!(slot, WritableSlot::KeyLineComment)
                    && meta_comment_text(&s).is_some()
                    && owned_value_at(current, &path).is_some();
                if sets_entry {
                    let text = meta_comment_text(&s).unwrap_or_default();
                    let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
                    let head = matches!(slot, WritableSlot::HeadComment | WritableSlot::Comments);
                    let foot = matches!(slot, WritableSlot::FootComment | WritableSlot::Comments);
                    out.push(ResolvedMetaWrite {
                        batch,
                        path,
                        on_key,
                        effect: MetaEffect::SetEntry {
                            head: head.then(|| lines.clone()),
                            foot: foot.then_some(lines),
                            line: matches!(slot, WritableSlot::Comments).then_some(text),
                        },
                    });
                    continue;
                }
                // Only the empty string clears. A text of newlines alone is not that: yq writes
                // blank comment lines for it, which `meta_comment_text` would trim to nothing.
                if !s.is_empty() {
                    // Only the clearing form is written so far (#2796): several targets with the
                    // root among them, a key among values, a target that is no entry, or newlines.
                    let (keyword, detail) = match slot {
                        WritableSlot::HeadComment => ("head_comment", ""),
                        WritableSlot::FootComment => ("foot_comment", ""),
                        WritableSlot::KeyLineComment => {
                            ("line_comment", " on a key node (`...` visits the keys too)")
                        }
                        _ => ("comments", ""),
                    };
                    let detail = if meta_comment_text(&s).is_none() {
                        // yq writes blank comment lines for it.
                        " made of newlines alone"
                    } else {
                        detail
                    };
                    sink.report(
                        DiagStyle::Yq,
                        &EvalError::new(format!(
                            "{keyword} = ... is not yet supported for a non-empty text{detail} \
                             (only the clearing form `{keyword} = \"\"`, #2796)"
                        )),
                        &no_location(),
                    );
                    return false;
                }
                MetaEffect::Clear {
                    head: matches!(slot, WritableSlot::HeadComment | WritableSlot::Comments),
                    line: matches!(slot, WritableSlot::Comments | WritableSlot::KeyLineComment),
                    foot: matches!(slot, WritableSlot::FootComment | WritableSlot::Comments),
                }
            }
            WritableSlot::Style => match validate_style(&s) {
                Some("tagged") if on_key => {
                    sink.report(
                        DiagStyle::Yq,
                        &keys_style_unsupported("the style `tagged`"),
                        &no_location(),
                    );
                    return false;
                }
                Some(style) if on_key => {
                    let (keys, merge) = match key_styles.get(&path) {
                        Some((Some(sel), mb)) => (sel.clone(), u8::from(*mb)),
                        _ => (
                            owned_value_at(current, &path)
                                .and_then(OwnedValue::as_object)
                                .map_or_else(Vec::new, |m| m.keys().map(str::to_owned).collect()),
                            3,
                        ),
                    };
                    MetaEffect::KeyStyle { style, keys, merge }
                }
                Some(style) => MetaEffect::Style(style),
                None => {
                    sink.report(
                        DiagStyle::Yq,
                        &EvalError::new(format!("unknown style {s}")),
                        &no_location(),
                    );
                    return false;
                }
            },
            WritableSlot::LineComment => MetaEffect::LineComment(meta_comment_text(&s)),
            WritableSlot::Tag => MetaEffect::Tag(s.clone()),
            // #9313: yq's alias node takes no anchor. The right side has run by here, so its
            // errors are raised; the name is not checked.
            WritableSlot::Anchor if document.name_at(&path).is_some() => continue,
            WritableSlot::Anchor => match meta_anchor_name(&s) {
                Ok(name) => MetaEffect::Anchor(name),
                Err(e) => {
                    sink.report(DiagStyle::Yq, &e, &no_location());
                    return false;
                }
            },
            WritableSlot::Explode => MetaEffect::Explode,
            WritableSlot::Alias => match meta_alias_name(&s) {
                Ok(Some(name)) => MetaEffect::Alias(name),
                // An empty text leaves the node as it is, a leftover `*x` included.
                Ok(None) => continue,
                Err(e) => {
                    sink.report(DiagStyle::Yq, &e, &no_location());
                    return false;
                }
            },
        };
        out.push(ResolvedMetaWrite {
            batch,
            path,
            on_key,
            effect,
        });
    }
    if is_update && !built_targets.is_empty() {
        return validate_built_meta_targets(slot, value, form, &built_targets, current, sink);
    }
    true
}

/// [`comment_tree_at_path_mut`], but growing `tree` to reach a node the
/// value tree has and the comment tree doesn't yet (#798): the real
/// evaluation's `TARGET |= .` (see `eval_meta_assign`) creates a missing
/// `.a.b` as `a: {b: null}`, and the reconciled tree for that fresh value
/// stops at a leaf for `a` -- so a key step into a leaf makes it an
/// object, an index step into a leaf makes it an array, and a missing
/// field/element is added with empty metadata, exactly what the emitter
/// assumes for a node it has no metadata for. A genuine mismatch (a key
/// step into an array node, or the reverse) is still `None`.
pub(super) fn comment_tree_at_path_or_create_mut<'t>(
    tree: &'t mut CommentTree,
    steps: &[TreeStep<'_>],
) -> Option<&'t mut CommentTree> {
    let mut node = tree;
    for step in steps {
        if matches!(node, CommentTree::Leaf(_) | CommentTree::Silent(_)) {
            let meta = node.take_meta();
            *node = match step {
                TreeStep::Key(_) => CommentTree::object(meta, IndexMap::new(), IndexMap::new()),
                TreeStep::Index(_) => CommentTree::array(meta, Vec::new()),
            };
        }
        node = match (node, step) {
            (CommentTree::Object(_, fields, _), TreeStep::Key(k)) => fields
                .entry((*k).to_string())
                .or_insert_with(CommentTree::empty),
            (CommentTree::Array(_, items), TreeStep::Index(i)) => {
                if items.len() <= *i {
                    items.resize_with(*i + 1, CommentTree::empty);
                }
                &mut items[*i]
            }
            _ => return None,
        };
    }
    Some(node)
}

/// Apply every write from [`resolve_meta_assign_writes`] into one result
/// document, mutating each target's `NodeMeta` directly -- mirrors
/// `propagate_assign_alias_marks`'s own "mutate in place, never replace the
/// node wholesale" rule. `value` is needed alongside `tree` for the two
/// rules real yq decides by the target's *value*, both live-verified:
///
/// - a `line_comment` written onto a block-rendered container has no line
///   of its own: yq's encoder holds it and writes it on a later one
///   (`.a line_comment = "y"` on `a:\n  b: 1` / `c: 2` prints `c: 2 # y`,
///   #7235), which [`defer_held_line_comments`] places, and loses it when
///   nothing follows; a block root, and a scalar root, never render one,
///   while a flow or empty container keeps it on its one line
///   (`a: {b: 1} # y`, `a: [] # y`) -- the emitter's own
///   [`defers_to_own_block`] is exactly that split;
/// - `style = "double"`/`"single"` on a non-string scalar turns it into the
///   quoted string, see [`plain_scalar_text`], unless `strip_style` says `-P` takes the
///   quotes off this result again: yq then writes the scalar of its own type (#10057). So it
///   does when a later write on the node takes them off ([`unquoted_later`], #10094).
///   A node that keeps a tag, or is given one by another write, is still turned into the
///   string: `-P` drops a core tag beside a number, and yq writes `!!float 1`.
///
/// A path that doesn't exist in this result (a later `del` in the pipe, or
/// a candidate the reconciled tree has no node for) is skipped.
///
/// `printed` says the result is printed as it stands, not read by a later stage of the pipe, and
/// `reader` how its tags are read then.
pub(super) fn apply_meta_assign_writes(
    writes: &[ResolvedMetaWrite],
    value: &mut OwnedValue,
    tree: &mut CommentTree,
    expand_default_merges: bool,
    printed: bool,
    strip_style: bool,
    reader: TagReader,
) -> Result<(), EvalError> {
    // Paths a container head was written to earlier in this pipe: that head lives on the
    // container's first entry, which a clear of the container's own slot does not reach.
    // Snapshot declared anchor styles/tags before any `Explode` clears `&anchor` marks, so
    // refusing a non-mapping alias under `"<<"` reports the anchor's true tag (`!!str`, `!foo`).
    let mut declared_anchors = DeclaredAnchorMeta::new();
    if expand_default_merges
        && writes
            .iter()
            .any(|write| matches!(write.effect, MetaEffect::Explode))
    {
        collect_declared_anchors(Some(value), tree, &mut declared_anchors);
    }
    // #9414, #9464: keep aliases (on retypes) and merging mappings synchronized with mutated anchors.
    let retypes = |write: &ResolvedMetaWrite| {
        matches!(
            write.effect,
            MetaEffect::Style(_) | MetaEffect::KeyStyle { .. } | MetaEffect::Tag(_)
        )
    };
    let has_retype = writes.iter().any(retypes);
    let mut following = if holds_merge_record(tree) || (has_retype && holds_alias_mark(tree)) {
        SharedNodes::of(tree).following(writes, value, tree, has_retype)
    } else {
        SharedNodes::default()
    };
    let mut followers_dirty = false;
    let mut container_heads: Vec<&[MetaPathStep]> = Vec::new();
    let unquoted = unquoted_later(writes);
    // Under `-P`, or where a quoting style is taken off again, the nodes a write tags (#10057).
    let keeps_types = strip_style || !unquoted.is_empty();
    let tagged: BTreeSet<&[MetaPathStep]> = writes
        .iter()
        .filter(|write| keeps_types && matches!(write.effect, MetaEffect::Tag(_)))
        .map(|write| write.path.as_slice())
        .collect();
    // The comment tree as the assignment being applied found it (#2796): its targets are judged
    // against it, so a head one target leaves on the next entry is not that entry's own.
    let mut before_batch: Option<(usize, CommentTree)> = None;
    // Only an assignment that writes entries needs the snapshot, taken before its first write of
    // any kind (a key node's text, a clear) changes the tree.
    let entry_batches: Vec<usize> = writes
        .iter()
        .filter(|write| matches!(write.effect, MetaEffect::SetEntry { .. }))
        .map(|write| write.batch)
        .collect();
    for (i, write) in writes.iter().enumerate() {
        if matches!(write.effect, MetaEffect::Explode) {
            if followers_dirty {
                following.follow(value, tree);
                followers_dirty = false;
            }
            let p = &write.path;
            following.aliases.retain(|(a, _)| !a.starts_with(p));
            following
                .merged_followers
                .retain(|(m, _, _)| !m.starts_with(p));
        } else if !following.aliases.is_empty() || !following.merged_followers.is_empty() {
            followers_dirty = true;
        }
        if entry_batches.contains(&write.batch)
            && !matches!(&before_batch, Some((batch, _)) if *batch == write.batch)
        {
            before_batch = Some((write.batch, tree.clone()));
        }
        let steps = tree_steps_of(&write.path);
        let Some(node_value) = owned_value_at_mut(value, &write.path) else {
            continue;
        };
        if let MetaEffect::Clear { head, .. } = write.effect {
            if head && !write.on_key && container_heads.contains(&write.path.as_slice()) {
                return Err(set_entry_unsupported(
                    "a head written to a mapping or sequence earlier in the same expression, then cleared",
                ));
            }
        }
        if let MetaEffect::Clear { head, line, foot } = write.effect {
            apply_clear(write, &steps, tree, head, line, foot);
            continue;
        }
        if let MetaEffect::SetEntry { head, foot, line } = &write.effect {
            // A later stage can have replaced the scalar this was resolved against with a
            // container, or the reverse.
            let container = match node_value {
                OwnedValue::Object(o) => Some(o.is_empty()),
                OwnedValue::Array(a) => Some(a.is_empty()),
                _ => None,
            };
            // The comment tree may still hold a leaf where a later stage built a container: grow
            // it to the first entry, which is where the head lands.
            let first_key = match node_value {
                OwnedValue::Object(o) => o.keys().next().map(str::to_owned),
                _ => None,
            };
            // Grow the parent container from `value` so an entry write on a newly built mapping
            // or sequence (e.g. `null` / `# f` written `.z = 1 | .z foot_comment = "q"`, #8788)
            // finds the container and every sibling in order instead of a `Leaf`.
            if let (Some((_, parent_steps)), Some((_, parent_path))) =
                (steps.split_last(), write.path.split_last())
            {
                if let Some(parent_value) = owned_value_at(value, parent_path) {
                    grow_parent_container_for_entry(tree, parent_steps, parent_value);
                }
            }
            if container == Some(false) {
                let mut grown = steps.clone();
                match &first_key {
                    Some(key) => grown.push(TreeStep::Key(key.as_str())),
                    None => grown.push(TreeStep::Index(0)),
                }
                comment_tree_at_path_or_create_mut(tree, &grown);
            }
            if container == Some(false)
                && head.is_some()
                && matches!(write.path.last(), Some(MetaPathStep::Key(_)))
            {
                container_heads.push(write.path.as_slice());
            }
            let Some((_, before)) = &before_batch else {
                return Err(set_entry_unsupported(
                    "the comments the assignment began with were not kept", // patchcov: coverage tolerate-line reason="unreachable: every batch with an entry write took its snapshot above (#2796)"
                ));
            };
            let by_null = match write.path.split_last() {
                Some((MetaPathStep::Index(i), parent_path)) => {
                    matches!(owned_value_at(value, parent_path), Some(OwnedValue::Array(items))
                        if items
                            .iter()
                            .skip(i.saturating_sub(1))
                            .take(1 + usize::from(*i > 0))
                            .any(OwnedValue::is_null))
                }
                _ => false,
            };
            apply_set_entry(
                &steps,
                tree,
                before,
                owned_value_at(value, &write.path)
                    .filter(|node| matches!(node, OwnedValue::Object(_) | OwnedValue::Array(_))),
                first_key.as_deref(),
                by_null,
                EntryText {
                    head: head.as_ref(),
                    foot: foot.as_ref(),
                    line: line.as_ref(),
                },
            )?;
            continue;
        }
        if let MetaEffect::SetKey { head, foot, line } = &write.effect {
            apply_set_key(
                &steps,
                tree,
                node_value,
                head.as_ref(),
                foot.as_ref(),
                line.as_ref(),
            )?;
            continue;
        }
        let Some(node) = comment_tree_at_path_or_create_mut(tree, &steps) else {
            continue;
        };
        if let MetaEffect::SetRoot { head, foot, line } = &write.effect {
            // A scalar root prints no head or foot of its own through a write (yq: `42` stays `42`).
            if matches!(node_value, OwnedValue::Object(_) | OwnedValue::Array(_)) {
                let meta = node.meta();
                let new_head = head.clone().unwrap_or_else(|| meta.head_comment().to_vec());
                let new_foot = foot.clone().unwrap_or_else(|| meta.foot_comment().to_vec());
                let written = meta.with_head_foot(new_head, new_foot);
                // #6903: a head written to the root replaces the document's preamble, `---` too.
                *node.meta_mut() = if head.is_some() {
                    written.with_preamble(None)
                } else {
                    written
                };
                if line.is_some() && !defers_to_own_block(node_value, node) {
                    node.meta_mut().comment.clone_from(line);
                }
            } else if head.is_some() {
                // The head written is not printed, but it still replaces the document's header: yq's
                // `# a` / `---` / `5` with `. head_comment = "x"` is `5` (#7099).
                let meta = node.meta();
                *node.meta_mut() = meta
                    .with_head_foot(Vec::new(), meta.foot_comment().to_vec())
                    .with_preamble(None);
            }
            continue;
        }
        match &write.effect {
            // On a block container the comment is stored too: yq's encoder cannot write it on the
            // key's line, holds it, and writes it on a later one, which [`defer_held_line_comments`]
            // places (`.a line_comment = "x"` on `a:` / `  c: 1` / `b: 6` is `b: 6 # x`, #7235).
            MetaEffect::LineComment(text) => {
                node.meta_mut().comment.clone_from(text);
            }
            MetaEffect::Style(style) => {
                // #9455: keep alias `*name` and its anchor's value intact when styling the alias itself.
                if node.alias_name().is_some() {
                    continue;
                }
                // #8259: setting a style other than `"tagged"` clears go-yaml's `TaggedStyle`,
                // dropping any explicit tag that matches the node's implicit/resolved tag
                // (`!!seq` on a sequence, `!!map` on a mapping, `!!str` on a scalar, etc.).
                let (drop_tag, dropped_str_tag) = restyle_drops_tag(node_value, node.meta(), style);
                let keeps_type = (strip_style || unquoted.get(i).is_some_and(|later| *later))
                    && (drop_tag || node.meta().tag().is_none())
                    && !tagged.contains(write.path.as_slice());
                if !keeps_type && quotes_scalar(style) {
                    if let Some(plain) = typed_scalar_text(node.meta(), node_value) {
                        *node_value = OwnedValue::String(plain.into());
                    }
                }
                // #6909, #8259: go-yaml quotes a string whose plain spelling it reads as another
                // type (a timestamp, `1_000`), so clearing the style of an untagged quoted string
                // or a `!!str`-tagged string keeps its quotes (never a quoted non-`!!str` tagged
                // scalar like `!!timestamp "2020-01-01"` or `!foo "123"`).
                let keeps_quotes = matches!(*style, "" | "flow")
                    && ((is_quoted_string_style(node.meta().style) && node.meta().tag().is_none())
                        || dropped_str_tag)
                    && matches!(&*node_value, OwnedValue::String(text)
                        if go_yaml_resolved_tag(text) != "!!str");
                let final_style: &'static str = if keeps_quotes { "double" } else { style };
                if drop_tag {
                    let updated = node.meta().with_tag(None).with_style(final_style);
                    *node.meta_mut() = updated;
                } else {
                    node.meta_mut().style = final_style;
                }
            }
            MetaEffect::KeyStyle { style, keys, merge } => {
                restyle_keys(node_value, node, style, keys, *merge)?;
            }
            MetaEffect::Anchor(name) => match name {
                Some(name) => {
                    node.meta_mut().clear_alias_mark();
                    node.meta_mut().anchor = Some(AnchorMark::Declares(name.clone()));
                }
                None => node.meta_mut().drop_alias(write.path.is_empty()),
            },
            MetaEffect::Explode => {
                if expand_default_merges {
                    if let OwnedValue::Object(map) = node_value {
                        explode_default_merge_at_node(map, node, &declared_anchors)?;
                    }
                }
                node.meta_mut().drop_alias(write.path.is_empty());
                node.meta_mut().clear_merge_record();
                node.clear_own_key_anchors(true);
                node.clear_shadow_anchor_marks();
            }
            MetaEffect::Alias(name) => {
                node.meta_mut().clear_alias_mark();
                node.meta_mut().anchor = Some(AnchorMark::Aliases(name.clone()));
            }
            MetaEffect::Tag(tag) if node.alias_name().is_none() => {
                // A scalar result is printed as its bare text, whatever its type.
                if !write.path.is_empty() && !write.on_key {
                    retype_unstyled_string(tag, node_value, node);
                }
                apply_tag(tag, node_value, node);
            }
            MetaEffect::Tag(_) => {}
            MetaEffect::TypedBy(tag) => {
                if node.alias_name().is_none() {
                    type_by_tag(tag, node_value, node, &write.path, reader)?;
                }
            }
            MetaEffect::Untag => {
                let untagged = node.meta().with_tag(None);
                *node.meta_mut() = untagged;
            }
            // Handled above, before the node is borrowed.
            MetaEffect::Clear { .. }
            | MetaEffect::SetRoot { .. }
            | MetaEffect::SetEntry { .. }
            | MetaEffect::SetKey { .. } => {} // patchcov: coverage tolerate-line reason="unreachable: apply_meta_assign_writes handles every Clear, SetRoot, SetEntry and SetKey before reaching this match (#2796)"
        }
    }
    if followers_dirty {
        following.follow(value, tree);
    }
    container_feet_placed(writes, value, tree, printed)
}

/// Whether a plain scalar given `style` is written as a string.
fn quotes_scalar(style: &str) -> bool {
    matches!(style, "double" | "single" | "literal" | "folded")
}

/// For each of `writes`, whether it quotes a node whose last style write does not (#10094): in yq a
/// node has one style, so `.a style = "double" | .a style = ""` over `a: 1` is `a: 1`. Empty when
/// there is no such write.
///
/// An `explode` gives each alias a copy of the node as it is styled there, so a style written after
/// one does not reach back over it.
fn unquoted_later(writes: &[ResolvedMetaWrite]) -> Vec<bool> {
    let quotes = |write: &ResolvedMetaWrite| match write.effect {
        MetaEffect::Style(style) => Some(quotes_scalar(style)),
        _ => None,
    };
    let last_plain = writes
        .iter()
        .rposition(|write| quotes(write) == Some(false))
        .unwrap_or(0);
    if writes[..last_plain]
        .iter()
        .all(|write| quotes(write) != Some(true))
    {
        return Vec::new();
    }
    let mut last_quotes: BTreeMap<&[MetaPathStep], bool> = BTreeMap::new();
    let mut unquoted = vec![false; writes.len()];
    for (write, unquoted) in writes.iter().zip(&mut unquoted).rev() {
        if matches!(write.effect, MetaEffect::Explode) {
            last_quotes.clear();
        } else if let Some(quoting) = quotes(write) {
            let last = *last_quotes.entry(write.path.as_slice()).or_insert(quoting);
            *unquoted = quoting && !last;
        }
    }
    unquoted
}

/// The error of a `... style = "x"` whose keys this cannot write as yq does (#7069).
pub(super) fn keys_style_unsupported(what: &str) -> EvalError {
    EvalError::new(format!(
        "`... style = ...` is not yet supported for the mapping keys with {what} (#7069)"
    ))
}

/// `... style = STYLE` on `keys`, the keys of the mapping `value` (`node` is its tree), as go-yaml
/// writes a key of that style (#7069).
///
/// - `""` and `"flow"` strip the quoting, which is `-P`'s rule but for the YAML 1.1 bool words
///   (`"yes"` is `yes` here): a key that would read as another type stays quoted.
/// - `"double"` and `"single"` quote every key, a number or a bool included.
/// - `"literal"` and `"folded"` are double quotes, since a simple key cannot be a block scalar.
///
/// The earlier entries of a repeated key are left alone, as `...` visits the last one only, and so
/// are an alias key and the members a `<<` brings in, which are the anchor's nodes.
#[cold]
#[inline(never)]
pub(super) fn restyle_keys(
    value: &mut OwnedValue,
    node: &mut CommentTree,
    style: &'static str,
    keys: &[String],
    merge: u8,
) -> Result<(), EvalError> {
    let OwnedValue::Object(members) = value else {
        return Ok(());
    };
    if node.alias_name().is_some() {
        return Ok(());
    }
    let quote = match style {
        "single" => "single",
        "double" | "literal" | "folded" => "double",
        _ => "",
    };
    let local: Option<BTreeSet<String>> = node.meta().merge_record().map(|record| {
        let slots = record.slots.iter();
        slots
            .filter_map(|slot| match slot {
                MergeSlotRecord::Local(key) => Some(key.clone()),
                MergeSlotRecord::Merge(_) => None,
            })
            .collect()
    });
    let selects_merge = merge & 2 != 0 || keys.iter().any(|k| k == "<<");
    if !quote.is_empty()
        && selects_merge
        && (local.is_some() || node.key_style("<<") == KEY_STYLE_PLAIN_MERGE)
    {
        return Err(keys_style_unsupported(
            "a quoted style and a `<<` merge key",
        ));
    }
    if merge & 1 != 0 && local.is_some() && style != "flow" {
        // `...` (or a `select` hitting `<<`'s value) visits the `[*a, *b]` of a merge key too.
        let meta = node.meta().clone().with_merge_block_style();
        *node.meta_mut() = meta;
    }
    for key in keys {
        if !members.contains_key(key)
            || node.key_alias(key).is_some()
            || local.as_ref().is_some_and(|local| !local.contains(key))
        {
            continue;
        }
        let refused = if matches!(members.key_note(key), Some(KeyNote::Collection(_))) {
            "a list or a mapping as a key"
        } else if !quote.is_empty()
            && node.key_anchor(key).is_some()
            && !key_reads_as_string(node, key)
        {
            // An alias of the key would be the string too, which the value of its node is not.
            "a quoted style and an anchor on a key that is not a string"
        } else if quote != "double" && key.contains(['\u{85}', '\u{2028}', '\u{2029}']) {
            // Bare, the key does not read back, and in single quotes it reads back as another.
            "a Unicode line break in a key"
        } else if quote == "single" && !can_single_quote(key) {
            "the style `single` and a character single quotes cannot hold"
        } else if matches!(style, "literal" | "folded") && !go_yaml_key_is_simple(key) {
            "a block scalar style and a key that holds a line break or is over 128 bytes"
        } else {
            ""
        };
        if !refused.is_empty() {
            return Err(keys_style_unsupported(refused));
        }
        node.restyle_key(key, quote);
        // The key's note says which entry of a repeated key the record above is of, and what the
        // key reads as: quoted, `1` is the string `"1"`, and `!!int 1` without its tag is `1`.
        let untagged = node.key_tag(key).is_none();
        match members.key_note(key) {
            Some(KeyNote::Plain) if !quote.is_empty() => {
                members.set_key_note(key, Some(KeyNote::Str));
            }
            Some(KeyNote::Tagged(_)) if untagged => {
                let note = if quote.is_empty() {
                    KeyNote::Plain
                } else {
                    KeyNote::Str
                };
                members.set_key_note(key, Some(note));
            }
            _ => {}
        }
    }
    Ok(())
}

/// The text a non-string scalar is written with: the one its node was written with (`~`, `0x1F`,
/// `True`, #3028) while that still names `value`, else the value's own.
fn typed_scalar_text(meta: &NodeMeta, value: &OwnedValue) -> Option<String> {
    meta.spelling()
        .filter(|spelling| spelling_names_value(spelling, value))
        .or_else(|| tagged_spelling(meta, value))
        .map(str::to_string)
        .or_else(|| plain_scalar_text(value))
}

/// Whether `style = <style>` (other than `"tagged"`) causes go-yaml's encoder to drop an explicit
/// tag on `(node_value, meta)`, returning `(drop_tag, dropped_str_tag)` (#8259).
///
/// In go-yaml (`yaml.v3`), assigning a style overwrites `node.Style`, clearing `yaml.TaggedStyle`.
/// Without `TaggedStyle`, go-yaml omits `node.Tag` whenever it matches the node's implicit tag
/// (`!!seq` on a sequence, `!!map` on a mapping, `!!str` on a scalar, or `!!int`/`!!float`/
/// `!!bool`/`!!null`/`!!timestamp` when `go_yaml_resolved_tag` of the scalar's spelling matches).
/// Custom tags (`!foo`), `!!binary`, `!!merge`, `!!set`, `!!omap`, and mismatched core tags
/// (`!!float 1`, `!!int -0`, `!!int abc`, `!!bool yes`, `!!map [1]`) stay explicit.
fn restyle_drops_tag(node_value: &OwnedValue, meta: &NodeMeta, style: &str) -> (bool, bool) {
    if style == "tagged" {
        return (false, false);
    }
    let Some(tag) = meta.tag() else {
        return (false, false);
    };
    match node_value {
        OwnedValue::Array(_) => (tag == "!!seq", false),
        OwnedValue::Object(_) => (tag == "!!map", false),
        scalar => {
            if tag == "!!str" {
                return (true, true);
            }
            if !matches!(
                tag,
                "!!int" | "!!float" | "!!bool" | "!!null" | "!!timestamp"
            ) {
                return (false, false);
            }
            // A `u64`-only `!!int` (> i64::MAX) is stored as `OwnedValue::String`; dropping
            // `!!int` would emit it quoted and turn it into `!!str`, so keep the tag explicit.
            if tag == "!!int" && matches!(scalar, OwnedValue::String(_)) {
                return (false, false);
            }
            let text = match scalar {
                OwnedValue::String(s) => Some(s.to_string()),
                other => typed_scalar_text(meta, other),
            };
            (
                text.as_deref()
                    .is_some_and(|t| go_yaml_resolved_tag(t) == tag),
                false,
            )
        }
    }
}

/// The scalar a string typed by a source tag reads as once that tag is gone or replaced: what its
/// text resolves to (`"1"` is the integer `1`), or `None` for a string that stays one.
///
/// Also returns `text` when it is a non-canonical bool or null spelling that
/// [`ResolvedScalar::to_owned_value`] drops (`True`, `TRUE`, `False`, `FALSE`, `Null`, `NULL`, `~`,
/// `""`), so the caller keeps it on [`NodeMeta::spelling`] (#9472).
fn retype_from_text(text: &str) -> Option<(OwnedValue, Option<String>)> {
    match resolve_plain_yq(text) {
        ResolvedScalar::Str => None,
        // The value keeps its spelling, so `0X2A` and `1_000` are written as they were (#8594).
        typed => {
            let owned = typed.to_owned_value(std::borrow::Cow::Borrowed(text));
            let spelling = match &owned {
                OwnedValue::Bool(true) => text != "true",
                OwnedValue::Bool(false) => text != "false",
                OwnedValue::Null => text != "null",
                _ => false,
            }
            .then(|| text.to_string());
            Some((owned, spelling))
        }
    }
}

/// Which strings of the run have no style in yq ([`settle_unstyled_strings`]): none that is known,
/// those whose node has none here either, or those a transcoded input was written with quotes for too.
static UNSTYLED_STRINGS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
const UNSTYLED_BARE: u8 = 1;
const UNSTYLED_QUOTED: u8 = 2;

/// What the stages of a program write, for [`settle_unstyled_strings`].
#[derive(Default)]
struct StagesWrite {
    literal: bool,
    style: bool,
    tag: bool,
}

/// Decide, before any input is read, which strings a `tag =` of `program` finds with no style
/// (#10236): yq's encoder quotes `"1"` from a JSON, properties, INI, XML or TOML input, or written as
/// a literal, only while it is tagged `!!str`, where a scalar quoted in YAML keeps its quotes.
///
/// A string copied from a quoted YAML scalar (`.a = .b`) has no style here though yq's has one, so
/// the program may only navigate, write literals and then write metadata. `alone` says that no
/// other program runs over the results.
pub(super) fn settle_unstyled_strings(program: &Expr, format: InputFormat, alone: bool) {
    let mut seen = StagesWrite::default();
    let known = alone
        && YAML_OUTPUT.load(std::sync::atomic::Ordering::SeqCst)
        && writes_only_literals(program, &mut seen)
        && seen.tag;
    let strings = match transcoded_input() {
        _ if !known => 0,
        // The text these are read as holds the quotes yq's encoder would pick.
        Some(
            TranscodedInput::Props
            | TranscodedInput::Ini
            | TranscodedInput::Xml
            | TranscodedInput::Toml,
        ) if !seen.style => UNSTYLED_QUOTED,
        _ if format == InputFormat::Json || seen.literal => UNSTYLED_BARE,
        _ => 0,
    };
    UNSTYLED_STRINGS.store(strings, std::sync::atomic::Ordering::SeqCst);
}

/// Whether every stage of `expr` navigates, writes a literal, or writes a literal to metadata, with
/// no value written once a tag is: the tag of a node written later is that of what is written.
fn writes_only_literals(expr: &Expr, seen: &mut StagesWrite) -> bool {
    let literal = |value: &Expr| matches!(strip_parens(value), Expr::Literal(_));
    let only_selects = |path: &Expr| {
        !jq::walk::any_subexpr(path, &mut |e| {
            matches!(
                e,
                Expr::Assign { .. }
                    | Expr::Update { .. }
                    | Expr::CompoundAssign { .. }
                    | Expr::AlternativeAssign { .. }
                    | Expr::MetaAssign { .. }
            )
        })
    };
    match expr {
        Expr::Paren(inner) => writes_only_literals(inner, seen),
        Expr::Pipe(stages) => stages.iter().all(|stage| writes_only_literals(stage, seen)),
        Expr::Identity | Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => true,
        Expr::Assign { path, value }
        | Expr::Update {
            path,
            filter: value,
        } => {
            seen.literal = true;
            !seen.tag && literal(value) && only_selects(path)
        }
        Expr::MetaAssign {
            target,
            slot,
            value,
            ..
        } => {
            match slot {
                MetaSlot::Tag => seen.tag = true,
                MetaSlot::Style => seen.style = true,
                MetaSlot::LineComment
                | MetaSlot::HeadComment
                | MetaSlot::FootComment
                | MetaSlot::Comments
                | MetaSlot::Anchor => {}
                MetaSlot::Explode | MetaSlot::Alias | MetaSlot::KeyName => return false,
            }
            literal(value) && only_selects(target)
        }
        _ => false,
    }
}

/// Make a string that has no style in yq ([`settle_unstyled_strings`]) what the same text written
/// plain in a YAML document is, for a `tag =` other than `!!str` (#10236): `"1"` is the integer `1`.
///
/// An empty text and `<<` stay strings: one may stand in a flow collection, where nothing at all
/// drops the item, and the other is written behind its `!!merge` tag.
fn retype_unstyled_string(tag: &str, value: &mut OwnedValue, node: &mut CommentTree) {
    let strings = UNSTYLED_STRINGS.load(std::sync::atomic::Ordering::SeqCst);
    let unstyled = match node.meta().style {
        "" => strings != 0,
        "single" | "double" | VALUE_STYLE_STRING => strings == UNSTYLED_QUOTED,
        _ => false,
    };
    if !unstyled || tag == "!!str" || node.meta().tag().is_some() {
        return;
    }
    let text = match &*value {
        OwnedValue::String(text) if !text.is_empty() => text.to_string(),
        _ => return,
    };
    if matches!(go_yaml_resolved_tag(&text), "!!str" | "!!merge") {
        return;
    }
    let mut meta = node.meta().with_style("");
    // A date, or a number only go-yaml reads, is a string that is written bare.
    if let Some((typed, _)) = retype_from_text(&text) {
        *value = typed;
        // A float of a JSON input is printed from its value unless its text is kept (`1e3`).
        meta = meta.with_spelling(Some(text));
    }
    *node.meta_mut() = meta;
}

/// `NODE tag = TAG` (#2796), the way go-yaml's encoder treats a node whose tag was assigned:
/// the tag is written only if it differs from the one the node would get anyway, and `!!str`
/// on a scalar that would read back as another type quotes it (and types it a string, for the
/// rest of the pipe and for `-o json`).
///
/// For a scalar, the tag it resolves to is that of its text ([`go_yaml_resolved_tag`], whatever
/// its quoting: `'1'` with `!!int` stays `'1'`, untagged, as yq prints it); a node already
/// quoted needs no `!!str`. A tag that does not start with `!` is written in the verbatim form
/// `!<tag>`. An empty text clears the tag. Every row is captured from yq v4.53.3.
pub(super) fn apply_tag(tag: &str, value: &mut OwnedValue, node: &mut CommentTree) {
    // Under any tag but `!!str` the text is no longer known to be a string (#10091): `.a = "2027-01-01"`
    // with `!!timestamp`, or with its tag cleared, is a plain date.
    if tag != "!!str" {
        if let OwnedValue::String(text) = value {
            if text.time_mark() == jq::TimeMark::Text {
                *text = jq::SharableString::from(text.as_str());
            }
        }
    }
    let mut current = node.meta().clone();
    // A tag written in the source keeps go-yaml's tagged style when the tag is replaced, so the
    // new one is written even where it is the scalar's own (`a: !!str 1` with `!!int` is
    // `a: !!int 1`); an empty text clears it, and the scalar reads as what its text says again.
    // A plain `<<` carries the `!!merge` tag YAML resolves it to (#5833), which yq replaces as it
    // would no tag at all (`a: <<` with `!!str` is `a: "<<"`).
    let implicit_merge = current.tag() == Some("!!merge")
        && current.style.is_empty()
        && matches!(&*value, OwnedValue::String(s) if s.as_ref() == "<<");
    let source_tagged = current.tag().is_some() && !implicit_merge;
    // Cleared, or set to the `!!merge` it resolves to, a plain `<<` is the merge scalar again, which
    // is written behind its tag: yq writes `!!merge <<` and `<<`, which read back alike, and an
    // untagged `<<` here is a computed string, written quoted.
    if (tag.is_empty() || tag == "!!merge")
        && matches!(current.style, "" | "tagged")
        && matches!(&*value, OwnedValue::String(s) if s.as_ref() == "<<")
    {
        *node.meta_mut() = current.with_tag(Some("!!merge".to_string()));
        return;
    }
    let explicit_text = |tag: &str| {
        if tag.starts_with('!') {
            tag.to_string()
        } else {
            format!("!<{tag}>")
        }
    };
    // A tag write leaves the node's text alone (#9441): yq reads the new tag over what was written,
    // so a scalar whose value does not hold its text (`!!float 0x1F`, `!!bool maybe`, `!!int -0`)
    // becomes that text again, and the tag below types it, where the value alone would print as `31`.
    // A quoted scalar that loses its tag is the string it was written as (`!!int "0"` is `"0"`).
    let keeps_quotes_cleared = is_quoted_string_style(current.style)
        && YAML_OUTPUT.load(std::sync::atomic::Ordering::SeqCst);
    if source_tagged && !matches!(&*value, OwnedValue::Object(_) | OwnedValue::Array(_)) {
        let text = match &*value {
            OwnedValue::String(_) => None,
            scalar => tagged_spelling(&current, scalar)
                .filter(|spelling| !spelling_names_value(spelling, scalar))
                .map(str::to_string)
                .or_else(|| {
                    (tag.is_empty() && keeps_quotes_cleared)
                        .then(|| {
                            current
                                .spelling()
                                .filter(|spelling| spelling_names_value(spelling, scalar))
                                .map(str::to_string)
                                .or_else(|| plain_scalar_text(scalar))
                        })
                        .flatten()
                }),
        };
        if let Some(text) = text {
            *value = OwnedValue::String(text.into());
        }
    }
    if tag.is_empty() {
        // In YAML a quoted scalar is the string it was written as; a plain one (or any, for another
        // encoder) reads as its text again, and a whole `!!float 0` (written without a point) is the
        // integer `0` (#9441).
        if source_tagged && !keeps_quotes_cleared {
            let retyped = match &*value {
                OwnedValue::String(text) => retype_from_text(text),
                OwnedValue::Float(f)
                    if current.tag() == Some("!!float")
                        && current.spelling().is_none()
                        && f.fract() == 0.0
                        && f.abs() < 9e15
                        && !(*f == 0.0 && f.is_sign_negative()) =>
                {
                    Some((OwnedValue::Int(*f as i64), None))
                }
                _ => None,
            };
            if let Some((typed, spelling)) = retyped {
                *value = typed;
                if spelling.is_some() {
                    current = current.with_spelling(spelling);
                }
            }
        }
        *node.meta_mut() = current.with_tag(None);
        return;
    }
    let natural = match &*value {
        OwnedValue::Object(_) => "!!map",
        OwnedValue::Array(_) => "!!seq",
        scalar => {
            let spelled = current
                .spelling()
                .filter(|spelling| spelling_names_value(spelling, scalar))
                .or_else(|| tagged_spelling(&current, scalar))
                .map(str::to_string);
            let text = match scalar {
                OwnedValue::String(s) => Some(s.to_string()),
                other => spelled.or_else(|| plain_scalar_text(other)),
            };
            let quoted = is_quoted_string_style(current.style)
                || matches!(current.style, "literal" | "folded");
            let resolved = text.as_deref().map_or("!!str", go_yaml_resolved_tag);
            if tag == "!!str" {
                if let Some(text) = text {
                    let needs_quotes = !quoted && resolved != "!!str" && !source_tagged;
                    if needs_quotes {
                        // forceQuoting: the text reads back as another type, so it is quoted.
                        node.meta_mut().style = "double";
                    }
                    *value = OwnedValue::String(text.into());
                }
                *node.meta_mut() = node
                    .meta()
                    .with_tag(source_tagged.then(|| tag.to_string()))
                    .with_spelling(None);
                return;
            }
            // Any other tag leaves the text alone; a string typed by a source tag is the type
            // its text resolves to, keeping a non-canonical bool/null spelling on `current` (#9472).
            if let (true, OwnedValue::String(text)) = (source_tagged, scalar) {
                if let Some((typed, spelling)) = retype_from_text(text) {
                    *value = typed;
                    if spelling.is_some() {
                        current = current.with_spelling(spelling);
                    }
                }
            }
            resolved
        }
    };
    let explicit = (source_tagged || tag != natural).then(|| explicit_text(tag));
    *node.meta_mut() = current.with_tag(explicit);
}

/// Give the scalar at `path` the type of `tag`, the core tag a write left on it, as `reader` has it
/// (#10097): over `a: "1"`, `.a tag = "!!int"` is the number `1` in yq's JSON and TOML, where YAML
/// keeps the quotes. An `Err` is a text yq's JSON encoder does not read as that type.
///
/// yq's TOML prints any text bare, which is no TOML for `zz`: only a number, `true` or `false` is
/// here, and another text stays a quoted string.
#[cold]
#[inline(never)]
fn type_by_tag(
    tag: &str,
    value: &mut OwnedValue,
    node: &mut CommentTree,
    path: &[MetaPathStep],
    reader: TagReader,
) -> Result<(), EvalError> {
    if matches!(&*value, OwnedValue::Object(_) | OwnedValue::Array(_)) {
        return Ok(());
    }
    let typed = match (reader, &*value) {
        (TagReader::Keeps, _) => None,
        // `-r` prints a scalar result's own text, whatever its tag: `0x1F`, and no error for `zz`.
        (TagReader::Json, _)
            if path.is_empty() && RAW_SCALARS.load(std::sync::atomic::Ordering::SeqCst) =>
        {
            None
        }
        (TagReader::Json, scalar) => {
            let text = match scalar {
                OwnedValue::String(text) => Some(text.to_string()),
                other => typed_scalar_text(node.meta(), other),
            };
            text.map(|text| jq::yq_tagged_json_scalar(&text, tag, path.len() + 1))
                .transpose()?
        }
        // The encoder leaves a null out of a table, and writes one in an array as `""`.
        (TagReader::Toml, _) if tag == "!!null" => {
            matches!(path.last(), Some(MetaPathStep::Key(_))).then_some(OwnedValue::Null)
        }
        (TagReader::Toml, OwnedValue::String(text)) => match retype_from_text(text) {
            Some((OwnedValue::Null, _) | (_, Some(_))) | None => None,
            Some((typed, None)) => Some(typed),
        },
        (TagReader::Toml, _) => None,
    };
    if let Some(typed) = typed {
        *value = typed;
        let meta = node.meta().with_spelling(None);
        *node.meta_mut() = meta;
    }
    Ok(())
}

/// Refuse a foot written to a collection whose place in yq's output the emitter does not model
/// (#2796). Run on the finished tree, since a later write or `-P` decides which collections are
/// written as blocks.
///
/// go-yaml prints the foot of a flow or empty collection below its line, and holds that of a block
/// one: it goes below the next entry's line (`b: 1` / `# x`), above the entries of a block value
/// there (`b:` / `# x` / `  c: 1`), and after a blank line where the document ends. The next entry of
/// a collection that ends the one around it is the one after that.
fn container_feet_placed(
    writes: &[ResolvedMetaWrite],
    value: &OwnedValue,
    tree: &CommentTree,
    printed: bool,
) -> Result<(), EvalError> {
    let feet: BTreeSet<&[MetaPathStep]> = writes
        .iter()
        .filter(|write| matches!(write.effect, MetaEffect::SetEntry { foot: Some(_), .. }))
        .map(|write| write.path.as_slice())
        .collect();
    if feet.is_empty() {
        return Ok(());
    }
    if writes.iter().any(|write| {
        matches!(write.effect, MetaEffect::SetEntry { .. })
            && (1..write.path.len()).any(|len| feet.contains(&write.path[..len]))
    }) {
        return Err(set_entry_unsupported(
            "a foot on a mapping or sequence and a text on an entry inside it",
        ));
    }
    let pretty = PRETTY_PRINT.load(std::sync::atomic::Ordering::Relaxed);
    feet.iter()
        .find_map(|path| foot_refusal(path, &feet, value, tree, pretty, printed))
        .map_or(Ok(()), |why| Err(set_entry_unsupported(why)))
}

/// Why the foot written to the node at `path` is refused, if it is ([`container_feet_placed`]).
fn foot_refusal(
    path: &[MetaPathStep],
    feet: &BTreeSet<&[MetaPathStep]>,
    value: &OwnedValue,
    tree: &CommentTree,
    pretty: bool,
    printed: bool,
) -> Option<&'static str> {
    let collection = |v: &OwnedValue| matches!(v, OwnedValue::Object(_) | OwnedValue::Array(_));
    let target = owned_value_at(value, path).filter(|v| collection(v))?;
    let (last, parent_path) = path.split_last()?;
    let node = comment_tree_at_path(tree, &tree_steps_of(path))?;
    let block = is_written_as_block(target, node, pretty);
    let in_sequence = matches!(last, MetaPathStep::Index(_));
    if in_sequence && !block {
        return None;
    }
    // A foot go-yaml already holds when it reaches the target competes for the same slot.
    let siblings = owned_value_at(value, parent_path)?;
    let parent = comment_tree_at_path(tree, &tree_steps_of(parent_path))?;
    let before = entry_beside(siblings, parent, last, Side::Before);
    if before.is_some_and(|(_, value, node)| ends_in_held_foot(value, node, pretty))
        || (block && ends_in_held_foot(target, node, pretty))
    {
        return Some("a mapping or sequence there ends in one that has foot comment lines");
    }
    if !block {
        return None;
    }
    if node.meta().merge_record().is_some() {
        return Some("a foot on a block mapping or sequence beside a merge key");
    }
    // The entry whose line go-yaml writes next, which takes the foot: the one after the target, or
    // after the innermost collection around it that the target does not end.
    let mut below = path;
    // A later stage would read the document as text, where such a foot is another node's.
    let later_stage = Some("a later stage of the pipe reads the document");
    let mut key_foot = false;
    let (around, holder, (step, next_value, next)) = loop {
        let Some((step, around)) = below.split_last() else {
            // The document ends there, and the foot goes below its last line.
            if !printed && (in_sequence || path.len() > 1) {
                return later_stage;
            }
            let held = key_foot || !tree.meta().foot_comment().is_empty();
            return held.then_some("the document ends there and has comment lines at its end");
        };
        let siblings = owned_value_at(value, around)?;
        let parent = comment_tree_at_path(tree, &tree_steps_of(around))?;
        if parent.meta().merge_record().is_some() {
            return Some("a foot on a block mapping or sequence beside a merge key");
        }
        if let Some(next) = entry_beside(siblings, parent, step, Side::After) {
            break (around, siblings, next);
        }
        if let Some(outer) = around.last() {
            // The foot of an entry is its key's, written at once; that of an item is held.
            let has_foot = !parent.meta().foot_comment().is_empty();
            if !parent.meta().value_foot().is_empty()
                || (has_foot && matches!(outer, MetaPathStep::Index(_)))
            {
                return Some("the mapping or sequence it ends has foot comment lines");
            }
            key_foot |= has_foot;
        }
        below = around;
    };
    if !printed && (in_sequence || around.len() + 1 < path.len()) {
        return later_stage;
    }
    if let (OwnedValue::Object(members), MetaPathStep::Key(key)) = (holder, &step) {
        if matches!(members.key_note(key), Some(KeyNote::Collection(_))) {
            return Some("the next entry's key is a mapping or sequence");
        }
    }
    if is_written_as_block(next_value, next, pretty) {
        return None;
    }
    if next.alias_name().is_none() && collection(next_value) {
        // yq writes `b:` / `# x` / `[1]`, which it cannot read back.
        return Some("the entry after a block mapping or sequence is a flow or empty one");
    }
    // An item's own foot replaces the held one, and go-yaml can take the lines that end a document
    // for its last item's.
    let item_foot = matches!(step, MetaPathStep::Index(_))
        && !(next.meta().foot_comment().is_empty()
            && (!around.is_empty() || tree.meta().foot_comment().is_empty()));
    let mut next_path = around.to_vec();
    next_path.push(step);
    (item_foot
        || feet.contains(next_path.as_slice())
        || !next.meta().value_head().is_empty()
        || !next.meta().value_foot().is_empty())
    .then_some("the entry after a block mapping or sequence takes a comment of its own")
}

/// Which neighbour [`entry_beside`] looks up.
#[derive(Clone, Copy)]
enum Side {
    Before,
    After,
}

/// The entry of the collection `value` (with `tree` for its presentation) that is written just
/// before or after the one `step` names.
fn entry_beside<'a>(
    value: &'a OwnedValue,
    tree: &'a CommentTree,
    step: &MetaPathStep,
    side: Side,
) -> Option<(MetaPathStep, &'a OwnedValue, &'a CommentTree)> {
    let beside = |at: usize| match side {
        Side::Before => at.checked_sub(1),
        Side::After => Some(at + 1),
    };
    match (value, step) {
        (OwnedValue::Object(members), MetaPathStep::Key(key)) => {
            let at = beside(members.get_index_of(key.as_str())?)?;
            let (key, value) = members.get_index(at)?;
            Some((MetaPathStep::Key(key.to_owned()), value, tree.field(key)))
        }
        (OwnedValue::Array(items), MetaPathStep::Index(at)) => {
            let at = beside(*at)?;
            Some((MetaPathStep::Index(at), items.get(at)?, tree.at_index(at)))
        }
        _ => None,
    }
}

/// Whether the last entry of the block collection `value`, or the last of that one and so on, is a
/// block collection with a foot, which go-yaml holds until after the lines of `value`.
fn ends_in_held_foot(mut value: &OwnedValue, mut tree: &CommentTree, pretty: bool) -> bool {
    while is_written_as_block(value, tree, pretty) {
        let last = match (value, tree) {
            (OwnedValue::Array(items), CommentTree::Array(_, slots)) => {
                items.last().zip(slots.get(items.len() - 1))
            }
            (OwnedValue::Object(members), CommentTree::Object(_, fields, _)) => fields
                .last()
                .and_then(|(key, node)| Some((members.get(key)?, node))),
            _ => None,
        };
        let Some((child, node)) = last else {
            return false;
        };
        let meta = node.meta();
        if is_written_as_block(child, node, pretty)
            && !(meta.foot_comment().is_empty() && meta.value_foot().is_empty())
        {
            return true;
        }
        (value, tree) = (child, node);
    }
    false
}

/// The refusal for a text write the comment tree cannot place exactly.
fn set_entry_unsupported(why: &str) -> EvalError {
    EvalError::new(format!(
        "head_comment/foot_comment/comments = ... is not yet supported here: {why} (#2796)"
    ))
}

/// Whether every collection from the root down to `parent_steps` is block style, `Err` if one is
/// flow (#2796: a flow collection prints its comments differently), `Ok(false)` if the path is not
/// in the tree at all.
fn block_ancestors(tree: &CommentTree, parent_steps: &[TreeStep<'_>]) -> Result<bool, EvalError> {
    let flow = || set_entry_unsupported("the collection is written in flow style");
    let mut ancestor = tree;
    if ancestor.style() == "flow" {
        return Err(flow());
    }
    for step in parent_steps {
        let next = match (ancestor, step) {
            (CommentTree::Object(_, fields, _), TreeStep::Key(k)) => fields.get(*k),
            (CommentTree::Array(_, items), TreeStep::Index(i)) => items.get(*i),
            _ => None,
        };
        let Some(next) = next else {
            return Ok(false);
        };
        if next.style() == "flow" {
            return Err(flow());
        }
        ancestor = next;
    }
    Ok(true)
}

/// The texts one entry write sets (#2796): a head, a foot and a line comment, each only when the
/// slot is written.
pub(super) struct EntryText<'a> {
    pub(super) head: Option<&'a Vec<String>>,
    pub(super) foot: Option<&'a Vec<String>>,
    pub(super) line: Option<&'a String>,
}

/// Ensure the parent container at `parent_steps` in `tree` is a [`CommentTree::Object`] or
/// [`CommentTree::Array`] populated with every member of `parent_value` in order (#8788).
///
/// When a write turns a scalar root (such as `null` or `5`) or an absent key into a collection
/// (`.z = 1`, `. = {"z": 1}`, `.a.b = 1`), [`reconcile_presentation`] leaves a [`CommentTree::Leaf`]
/// carrying the container's own head and foot comments at `parent_steps`, so [`apply_set_entry`]
/// would otherwise see a leaf and drop the entry's comment.
fn grow_parent_container_for_entry(
    tree: &mut CommentTree,
    parent_steps: &[TreeStep<'_>],
    parent_value: &OwnedValue,
) {
    let Some(parent) = comment_tree_at_path_or_create_mut(tree, parent_steps) else {
        return;
    };
    match parent_value {
        OwnedValue::Object(val_fields) => {
            if matches!(parent, CommentTree::Leaf(_) | CommentTree::Silent(_)) {
                let meta = parent.take_meta();
                let mut fields = IndexMap::with_capacity(val_fields.len());
                for key in val_fields.keys() {
                    fields.insert(key.to_owned(), CommentTree::empty());
                }
                *parent = CommentTree::object(meta, fields, IndexMap::new());
            } else if let CommentTree::Object(_, fields, _) = parent {
                if val_fields.keys().any(|k| !fields.contains_key(k)) {
                    let mut rebuilt = IndexMap::with_capacity(val_fields.len());
                    for key in val_fields.keys() {
                        let child = fields.swap_remove(key).unwrap_or_else(CommentTree::empty);
                        rebuilt.insert(key.to_owned(), child);
                    }
                    **fields = rebuilt;
                }
            }
        }
        OwnedValue::Array(val_items) => {
            if matches!(parent, CommentTree::Leaf(_) | CommentTree::Silent(_)) {
                let meta = parent.take_meta();
                let items = (0..val_items.len()).map(|_| CommentTree::empty()).collect();
                *parent = CommentTree::array(meta, items);
            } else if let CommentTree::Array(_, items) = parent {
                if items.len() < val_items.len() {
                    items.resize_with(val_items.len(), CommentTree::empty);
                }
            }
        }
        _ => {}
    }
}

/// The collection an entry write is in, with what decides there where held lines stay.
enum Holder {
    Mapping { last_entry: bool },
    Sequence { by_null: bool },
}

/// What [`beside_held_lines`] judges: the members an entry write involves, as the assignment found
/// them, and what it writes.
struct HeldLines<'a> {
    target: Option<&'a CommentTree>,
    /// The entry after the target, where the write can reach it.
    next: Option<&'a CommentTree>,
    /// The root collection's first entry, where the target is it or the one after it.
    first: Option<&'a CommentTree>,
    collection: Holder,
    head: bool,
    /// Whether anything but a head is written.
    foot: bool,
}

/// Whether an entry write stands beside the comment lines the entries already hold as it does in
/// yq (#2796), or the refusal.
///
/// go-yaml keeps the lines above and below a mapping entry on its *key* node, and a write to the
/// value sets the value's own: it prints the value's foot, then the key's foot, then the next
/// key's head, or the value's head where that key has none. So a head the target holds is never
/// touched, one the next entry holds stays under a foot, and a foot the target holds stays above a
/// head. A sequence item holds its lines itself, so a head replaces the one it had.
fn beside_held_lines(held: &HeldLines<'_>) -> Result<(), EvalError> {
    let has_head =
        |node: Option<&CommentTree>| node.is_some_and(|n| !n.meta().head_comment().is_empty());
    let has_foot =
        |node: Option<&CommentTree>| node.is_some_and(|n| !n.meta().foot_comment().is_empty());
    let deferred = |node: Option<&CommentTree>| {
        node.is_some_and(|n| !n.meta().value_head().is_empty() || !n.meta().value_foot().is_empty())
    };
    if ![held.target, held.next]
        .into_iter()
        .any(|node| has_head(node) || has_foot(node))
    {
        return Ok(());
    }
    let refused = if has_foot(held.first) {
        // Such lines can be the second entry's head in yq (`a: 1 # l` / `# f` / blank / `# g`).
        Some("the document's first entry has comment lines below it")
    } else if deferred(held.target) || deferred(held.next) {
        Some("the node or the next entry has comment lines between its key and its value")
    } else {
        match held.collection {
            Holder::Mapping { last_entry }
                if has_foot(held.target) && (held.foot || last_entry) =>
            {
                Some("the node already has foot comment lines (in the document or from an earlier write)")
            }
            Holder::Mapping { .. } if held.head && has_head(held.next) => {
                Some("the next entry already has head comment lines (in the document or from an earlier write)")
            }
            Holder::Sequence { .. } if held.foot => Some(
                "a foot or line comment on a sequence item where it or the next one already has \
                 comment lines (in the document or from an earlier write)",
            ),
            Holder::Sequence { by_null: true } => {
                Some("the item is null or follows a null item, and has comment lines around it")
            }
            Holder::Mapping { .. } | Holder::Sequence { .. } => None,
        }
    };
    refused.map_or(Ok(()), |why| Err(set_entry_unsupported(why)))
}

/// Apply a text write to a mapping value or sequence item (`.a.b head_comment = "x"`, #2796), or
/// refuse it.
///
/// yq does not print such a comment above or below the node. go-yaml's emitter keeps one
/// pending slot per kind and flushes it at the next event that processes it, so, in a block
/// collection (all measured against pinned v4.53.3, every rule below):
///
/// - a **mapping value's head** waits for the next key: it prints just above it, at its indent,
///   unless that key has a head of its own, which replaces it (the write is then lost); after
///   the *last* value it prints below the entry, at the entry's indent;
/// - a **mapping value's foot** prints below the entry followed by a blank line, except after
///   the last entry, where there is none;
/// - a **sequence item's head** prints above the item; its foot below, with the same blank
///   line rule;
/// - `comments` is all three: the line comment, then the foot, then the head (so `a: 1 # x`,
///   `# x`, a blank, `# x`, `b:`), and after a last entry head, a blank and foot.
///
/// Where those lines belong in this tree is the entry-level head and foot of the member (what
/// `# mid` above `b:` is): the next member's head for a value head, this member's foot for the
/// rest. Lines the members involved already hold are left in place where yq keeps them apart from
/// the write ([`beside_held_lines`]), and the write is refused elsewhere. So is anything under a
/// flow collection.
///
/// A mapping value that is itself a collection (`container`) keeps its lines on its own node, where
/// [`emit_yaml_value`] writes them as go-yaml does: the head above its first entry, inside the
/// brackets of a flow one, and the foot where [`container_feet_placed`] says. One that is a sequence
/// item takes them as a scalar item does.
///
/// `by_null` says the target is a sequence item that is null or follows one: yq moves the
/// comments around a bare `-` to the next item, which this tree does not.
pub(super) fn apply_set_entry(
    steps: &[TreeStep<'_>],
    tree: &mut CommentTree,
    before: &CommentTree,
    container: Option<&OwnedValue>,
    first_key: Option<&str>,
    by_null: bool,
    text: EntryText<'_>,
) -> Result<(), EvalError> {
    let EntryText { head, foot, line } = text;
    let Some((last, parent_steps)) = steps.split_last() else {
        return Ok(());
    };
    if !block_ancestors(tree, parent_steps)? {
        return Ok(());
    }
    let Some(parent) = comment_tree_at_path_or_create_mut(tree, parent_steps) else {
        return Ok(());
    };
    let lines_of = |head: Option<&Vec<String>>, foot: Option<&Vec<String>>, last_entry: bool| {
        // After the last member a head and a foot are separated by a blank line.
        let mut out = Vec::new();
        if last_entry {
            if let Some(head) = head {
                out.extend(head.iter().cloned());
            }
            if head.is_some() && foot.is_some() {
                out.push(String::new());
            }
            if let Some(foot) = foot {
                out.extend(foot.iter().cloned());
            }
        } else if let Some(foot) = foot {
            // The blank line after a non-last foot is `join_block_entries`'s.
            out.extend(foot.iter().cloned());
        }
        out
    };
    let object_keys: Option<(String, Option<String>)> = match (&*parent, last) {
        (CommentTree::Object(_, fields, _), TreeStep::Key(k)) => fields.get_index_of(*k).map(|i| {
            let next = fields.get_index(i + 1).map(|(nk, _)| nk.clone());
            ((*k).to_string(), next)
        }),
        _ => None,
    };
    // Either kind of collection reduces to "the members, in order" and which one is the target.
    let (members, index): (Vec<&mut CommentTree>, usize) = match (parent, last) {
        (CommentTree::Object(_, fields, _), TreeStep::Key(k)) => {
            let Some(index) = fields.get_index_of(*k) else {
                return Ok(());
            };
            (fields.values_mut().collect(), index)
        }
        (CommentTree::Array(_, items), TreeStep::Index(i)) => (items.iter_mut().collect(), *i),
        _ => return Ok(()),
    };
    let is_map = matches!(last, TreeStep::Key(_));
    let count = members.len();
    if index >= count {
        return Ok(());
    }
    let last_entry = index + 1 == count;
    let mut members = members;
    if container.is_some() && matches!(members[index].meta().anchor, Some(AnchorMark::Aliases(_))) {
        return Err(set_entry_unsupported(
            "the collection is an alias (yq prints the head after the alias line)",
        ));
    }
    // What each member of the parent held when this assignment began: lines a target of the same
    // assignment deposited are not what yq's emitter would find there.
    let held_before = |at: usize| match (comment_tree_at_path(before, parent_steps), &object_keys) {
        (Some(CommentTree::Object(_, fields, _)), Some((cur_k, next_k))) => {
            let key = if at == index {
                Some(cur_k.as_str())
            } else {
                next_k.as_deref()
            };
            key.and_then(|k| fields.get(k))
        }
        (Some(CommentTree::Object(_, fields, _)), None) => {
            fields.get_index(at).map(|(_, node)| node)
        }
        (Some(CommentTree::Array(_, items)), _) => items.get(at),
        _ => None,
    };
    let target = held_before(index);
    // The head of a sequence item that is a collection never touches the next entry.
    let apart = container.is_some() && !is_map && foot.is_none() && line.is_none();
    let next = if apart || last_entry {
        None
    } else {
        held_before(index + 1)
    };
    // Not `held_before(0)`, which reads any entry but the target as the one after it.
    let first = match before {
        CommentTree::Object(_, fields, _) => fields.get_index(0).map(|(_, node)| node),
        CommentTree::Array(_, items) => items.first(),
        CommentTree::Leaf(_) | CommentTree::Silent(_) => None,
    }
    .filter(|_| parent_steps.is_empty() && index <= 1);
    if let (Some(collection), true) = (container, is_map) {
        return set_collection_value(members[index], collection, next, first, first_key, text);
    }
    beside_held_lines(&HeldLines {
        target,
        next,
        first,
        collection: if is_map {
            Holder::Mapping { last_entry }
        } else {
            Holder::Sequence { by_null }
        },
        head: head.is_some(),
        foot: foot.is_some() || line.is_some(),
    })?;
    if let Some(line) = line {
        members[index].meta_mut().comment = Some(line.clone());
    }
    let (set_head, set_foot) = (head, foot);
    if is_map {
        // A mapping value's head is the next key's, or trails the last entry.
        let own_foot = if last_entry {
            lines_of(set_head, set_foot, true)
        } else {
            if let Some(head) = set_head {
                let next = members[index + 1].meta();
                *members[index + 1].meta_mut() =
                    next.with_head_foot(head.clone(), next.foot_comment().to_vec());
            }
            lines_of(None, set_foot, false)
        };
        if !own_foot.is_empty() {
            // Keeping the head a target before this one left here, as the next key's.
            let meta = members[index].meta();
            *members[index].meta_mut() =
                meta.with_head_foot(meta.head_comment().to_vec(), own_foot);
        }
    } else {
        // A sequence item's head is its own, above it, and replaces the one it had.
        let meta = members[index].meta();
        let own_head = set_head.map_or_else(|| meta.head_comment().to_vec(), Clone::clone);
        let own_foot = if set_foot.is_some() {
            lines_of(None, set_foot, last_entry)
        } else {
            meta.foot_comment().to_vec()
        };
        *members[index].meta_mut() = meta.with_head_foot(own_head, own_foot);
    }
    Ok(())
}

/// Write the texts of an entry write to the mapping value `node`, a `collection` (#2796). `next` is
/// the entry after it, and `first` the document's first entry where the target is it or the second,
/// both as the assignment found them; `first_key` is the collection's own first key.
fn set_collection_value(
    node: &mut CommentTree,
    collection: &OwnedValue,
    next: Option<&CommentTree>,
    first: Option<&CommentTree>,
    first_key: Option<&str>,
    text: EntryText<'_>,
) -> Result<(), EvalError> {
    let EntryText { head, foot, line } = text;
    let holds = |why| Err(set_entry_unsupported(why));
    if foot.is_some() && first.is_some_and(|n| !n.meta().foot_comment().is_empty()) {
        return holds("the document's first entry has comment lines below it");
    }
    if let Some(head) = head {
        let empty = !is_non_empty_collection(collection);
        let flow = node.style() == "flow";
        // An empty `[]` has no entry to print a head above: it waits for the next key, as a
        // scalar's does. `{}` prints it between its braces.
        if empty
            && matches!(collection, OwnedValue::Array(_))
            && next.is_some_and(|n| !n.meta().head_comment().is_empty())
        {
            return holds("the next entry already has head comment lines");
        }
        let own_first = match &mut *node {
            CommentTree::Object(_, fields, _) => first_key.and_then(|key| fields.get_mut(key)),
            CommentTree::Array(_, items) => items.first_mut(),
            CommentTree::Leaf(_) | CommentTree::Silent(_) => None,
        };
        match own_first {
            Some(own) if !own.meta().head_comment().is_empty() => {
                return holds("the first entry already has head comment lines");
            }
            // In a block collection the head is the first entry's, at that entry's indent.
            Some(own) if !empty && !flow => {
                let meta = own.meta();
                *own.meta_mut() = meta.with_head_foot(head.clone(), meta.foot_comment().to_vec());
            }
            _ => *node.meta_mut() = node.meta().with_value_head(head.clone()),
        }
    }
    if let Some(foot) = foot {
        *node.meta_mut() = node.meta().with_value_foot(foot.clone());
    }
    if let Some(line) = line {
        node.meta_mut().comment = Some(line.clone());
    }
    Ok(())
}

/// Apply a text write to a mapping key node (`(.a | key) head_comment = "x"`, #2796), or refuse
/// it.
///
/// yq keeps the comments above and below an entry on its key, so this is the natural place for
/// them, and the tree stores them as the member's own head and foot lines: the head goes above
/// the key (replacing what was there: `# mid` above `b:` is `b`'s head), the foot below the entry
/// (the blank line after a non-last foot is the joiner's), and a line comment on the key's line,
/// which for a scalar value is the value's own. Measured against pinned v4.53.3 on the same
/// shapes as [`apply_set_entry`]. Refused rather than merged: a foot or a line comment already
/// there (go-yaml prints a key's line comment on a later line when the value has one), and
/// anything under a flow collection.
///
/// Over a mapping or sequence written on the lines below (`a: # x`, #7069) the line comment is
/// the key's own, replacing any it had, and only one line on its own is written. A flow or empty
/// collection is refused (yq holds the text for a later line), as is an anchored or tagged one
/// (yq writes `a: # x` / `&y` above the entries, which it cannot read back).
pub(super) fn apply_set_key(
    steps: &[TreeStep<'_>],
    tree: &mut CommentTree,
    value: &OwnedValue,
    head: Option<&Vec<String>>,
    foot: Option<&Vec<String>>,
    line: Option<&String>,
) -> Result<(), EvalError> {
    let Some((TreeStep::Key(key), parent_steps)) = steps.split_last() else {
        return Ok(());
    };
    if !block_ancestors(tree, parent_steps)? {
        return Ok(());
    }
    // The write may name a member the value tree only gained from the real evaluation (`(.z.y |
    // key) ...` on a document without `z`): grow the comment tree to it.
    comment_tree_at_path_or_create_mut(tree, steps);
    let Some(CommentTree::Object(_, fields, _)) =
        comment_tree_at_path_or_create_mut(tree, parent_steps)
    else {
        return Ok(());
    };
    let Some(member) = fields.get_mut(*key) else {
        return Ok(()); // patchcov: coverage tolerate-line reason="unreachable: the member was grown just above, so the parent object has it (#2796)"
    };
    if foot.is_some() && !member.meta().foot_comment().is_empty() {
        return Err(set_entry_unsupported(
            "the key already has foot comment lines",
        ));
    }
    let scalar = !matches!(value, OwnedValue::Object(_) | OwnedValue::Array(_));
    if let Some(text) = line {
        if !scalar
            && (head.is_some()
                || foot.is_some()
                || text.contains(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'])
                || !defers_to_own_block(value, member)
                || member.meta().anchor.is_some()
                || member.meta().tag().is_some())
        {
            return Err(set_entry_unsupported(
                "a line comment on the key of a flow, empty, anchored or tagged mapping or \
                 sequence value, or one of several lines or with a head or foot",
            ));
        }
        if member.meta().comment.is_some() {
            return Err(set_entry_unsupported(
                "the entry already has a line comment",
            ));
        }
        if scalar {
            member.meta_mut().comment = Some(text.clone());
        }
    }
    let meta = member.meta();
    let new_head = head
        .cloned()
        .unwrap_or_else(|| meta.head_comment().to_vec());
    let new_foot = foot
        .cloned()
        .unwrap_or_else(|| meta.foot_comment().to_vec());
    *member.meta_mut() = meta.with_head_foot(new_head, new_foot);
    if let (Some(text), Some(parent)) =
        (line, comment_tree_at_path_or_create_mut(tree, parent_steps))
    {
        if scalar {
            // A comment the key already held (`a: # old` with no value) would print in place of
            // the one just written to the entry.
            parent.clear_key_comment(key);
        } else {
            parent.set_key_comment(key, text.clone());
        }
    }
    Ok(())
}

/// Apply a clearing write (`head_comment = ""`, `foot_comment = ""`, `comments = ""`, #2796).
///
/// yq keeps a standalone comment on the node it sits next to: the comment lines above `b:`
/// in a mapping belong to the *key* node `b`, and the ones above a sequence item to the item
/// itself. This comment tree stores them on the member's own [`NodeMeta`] either way, so what
/// a write clears depends on which node it addresses:
///
/// - a key node (`...` only) clears the member's head/foot lines and its key-line comment;
/// - a value node clears its trailing line comment, and its head/foot lines only where the
///   value *is* the node those lines belong to in yq: the document root and a sequence item.
///   A mapping value's lines are its key's, which `.a head_comment = ""` leaves alone
///   (live-verified against pinned v4.53.3 on `# mid\nb:` and `# inner\n  c: 2`).
pub(super) fn apply_clear(
    write: &ResolvedMetaWrite,
    steps: &[TreeStep<'_>],
    tree: &mut CommentTree,
    head: bool,
    line: bool,
    foot: bool,
) {
    if write.on_key {
        let Some((TreeStep::Key(key), parent_steps)) = steps.split_last() else {
            return; // patchcov: coverage tolerate-line reason="unreachable: a key-node write is only built for a member (resolve_one_meta_assign pushes `path` + Key(member)), so its last step is always a Key (#2796)"
        };
        let Some(parent) = comment_tree_at_path_or_create_mut(tree, parent_steps) else {
            return; // patchcov: coverage tolerate-line reason="unreachable: the parent path is a candidate of the same path(..) walk and the value tree has it, so the comment tree is grown to it (#2796)"
        };
        if line {
            parent.clear_key_comment(key);
        }
        if head || foot {
            if let CommentTree::Object(_, fields, _) = parent {
                if let Some(member) = fields.get_mut(*key) {
                    clear_head_foot(member, head, foot);
                }
            }
        }
        return;
    }
    let Some(node) = comment_tree_at_path_or_create_mut(tree, steps) else {
        return;
    };
    if line {
        node.meta_mut().comment = None;
    }
    if head || foot {
        if matches!(steps.last(), None | Some(TreeStep::Index(_))) {
            clear_head_foot(node, head, foot);
        }
        if !matches!(steps.last(), Some(TreeStep::Index(_))) {
            // #9045: on the document root or a mapping value node, clearing
            // `head_comment`/`foot_comment`/`comments` also drops `value_head`/`value_foot`
            // (without touching a mapping key's comments).
            let clear_head = head && !node.meta().value_head().is_empty();
            let clear_foot = foot && !node.meta().value_foot().is_empty();
            if clear_head || clear_foot {
                let mut meta = node.meta().clone();
                if clear_head {
                    meta = meta.with_value_head(Vec::new());
                }
                if clear_foot {
                    meta = meta.with_value_foot(Vec::new());
                }
                *node.meta_mut() = meta;
            }
        }
    }
}

/// Drop the standalone head and/or foot lines of `node`, keeping everything else.
fn clear_head_foot(node: &mut CommentTree, head: bool, foot: bool) {
    let meta = node.meta();
    let kept_head = if head {
        Vec::new()
    } else {
        meta.head_comment().to_vec()
    };
    let kept_foot = if foot {
        Vec::new()
    } else {
        meta.foot_comment().to_vec()
    };
    // #6903: a first document's `---` marker and the comments around it are yq's head comment of
    // its root, so a write to the head replaces them, marker included.
    let written = if head {
        meta.with_head_foot(kept_head, kept_foot)
            .with_preamble(None)
    } else {
        meta.with_head_foot(kept_head, kept_foot)
    };
    *node.meta_mut() = written;
}
