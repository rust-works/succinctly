//! A program that some documents are evaluated by another reading of.
//!
//! The run goes by the program as parsed. One other reading (#7069) makes the writes of a `with` or
//! `|=` body that writes metadata behind a `select` stages, as yq answers unless positions share a
//! node: not over an alias or a merge key, written or read, or in `ea`. The other (#8132) renames a
//! node's own key in a body that would drop the rename: not over a merge key, or in `ea`, and only
//! where every rename is a stage of the program ([`renames_in_stages`]). A third (#10118) writes a
//! fold over the document as the update it is ([`fold_copies::as_document_update`]), which keeps
//! the document's presentation: not over a merge key, whose mapping the update iterates in another
//! order than yq, over JSON, or in `ea`. A fourth (#10119) renames the keys that a write through
//! `...` selects ([`DescentKeyWrite`]). A fifth (#10128) makes a merge of the document that has
//! metadata writes behind it as the write it is ([`merge_then_metadata`]): only over a document that
//! the two readings answer alike ([`keeps_its_nodes_when_merged`]). A sixth (#10223) renames the keys
//! that `key | select(..)` selects ([`selected_key_renames`]), under the conditions of the first.

use super::*;
use std::cell::RefCell;

/// The run's program, and its other readings where they are other programs.
struct Readings {
    program: Expr,
    /// Metadata behind a `select` by stages.
    by_stages: Option<Expr>,
    /// Own keys renamed.
    own_keys: Option<Expr>,
    /// A fold over the document, or a merge of it, as an update of it.
    in_place: Option<Expr>,
    /// The keys `...` selects renamed.
    descent_keys: Option<DescentKeyWrite>,
}

/// `(... | select(. == "OLD")) = "NEW"`, which yq writes to the values and to the mapping keys that
/// are `OLD`, and the program itself to the values only (#10119).
struct DescentKeyWrite {
    /// The names of `X` and `Y` in `(.X.Y | ... | select(..))`.
    prefix: Vec<String>,
    old: String,
    new: String,
    /// The rename of the keys and then the write of the values.
    read: Expr,
}

impl DescentKeyWrite {
    /// `program` read as the rename of the keys and the write of the values, where it is such a write
    /// and nothing else. `select(is_key and . == "OLD")` is the rename alone.
    ///
    /// `OLD` is a name that is a string wherever it stands, and not a pattern, so that a key and a
    /// value compare with it by their text.
    fn of(program: &Expr) -> Option<Self> {
        let (path, value, is_update) = match strip_parens(program) {
            Expr::Assign { path, value } => (path, value, false),
            Expr::Update { path, filter } => (path, filter, true),
            _ => return None,
        };
        let Expr::Literal(Literal::String(new)) = strip_parens(value) else {
            return None;
        };
        let mut stages = Vec::new();
        flat_stages(path, &mut stages);
        let [steps @ .., Expr::RecursiveDescentWithKeys, Expr::Builtin(Builtin::Select(cond))] =
            stages.as_slice()
        else {
            return None;
        };
        let (keys_only, test) = match strip_parens(cond) {
            Expr::And(l, r) => match (strip_parens(l), strip_parens(r)) {
                (Expr::Builtin(Builtin::IsKey), test) | (test, Expr::Builtin(Builtin::IsKey)) => {
                    (true, test)
                }
                _ => return None,
            },
            test => (false, test),
        };
        let Expr::Compare {
            op: jq::CompareOp::Eq,
            left,
            right,
        } = test
        else {
            return None;
        };
        let (Expr::Identity, Expr::Literal(Literal::String(old))) =
            (strip_parens(left), strip_parens(right))
        else {
            return None;
        };
        let is_name = |text: &str| !text.contains(['*', '?']) && text != "<<";
        let prefix = steps
            .iter()
            .map(|step| match step {
                Expr::Field(name) if is_name(name) => Some(name.clone()),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        let (old, new) = (old.to_string(), new.to_string());
        let reads_as_a_string = old.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && !["true", "false", "null"].contains(&old.to_lowercase().as_str());
        // `..` names the node it starts at too, whose own key `...` does not visit.
        if !reads_as_a_string
            || !is_name(&old)
            || new == "<<"
            || old == new
            || prefix.last() == Some(&old)
        {
            return None;
        }
        let selected = |of: Expr| {
            let mut stages: Vec<Expr> = steps.iter().map(|&step| step.clone()).collect();
            stages.push(Expr::RecursiveDescent);
            stages.push(Expr::Builtin(Builtin::Select(Box::new(Expr::Compare {
                op: jq::CompareOp::Eq,
                left: Box::new(of),
                right: right.clone(),
            }))));
            Expr::pipe(stages)
        };
        // The bare comma marks a rename that is half of a write (`Expr::is_split_key_rename`).
        let keys = Expr::Comma(vec![selected(Expr::Builtin(Builtin::Key))]);
        let rename = Expr::MetaAssign {
            target: Box::new(Expr::Pipe(vec![keys, Expr::Builtin(Builtin::Key)].into())),
            slot: MetaSlot::KeyName,
            value: value.clone(),
            is_update,
        };
        let read = if keys_only {
            rename
        } else {
            let path = Box::new(selected(Expr::Identity));
            let write = if is_update {
                Expr::Update {
                    path,
                    filter: value.clone(),
                }
            } else {
                Expr::Assign {
                    path,
                    value: value.clone(),
                }
            };
            Expr::pipe(vec![rename, write])
        };
        Some(Self {
            prefix,
            old,
            new,
            read,
        })
    }

    /// Whether `doc` has such a key, and every one can be renamed: a mapping here holds no key twice,
    /// so one that has both names, or a document that repeats a key, keeps the keys as they are.
    fn renames_in(&self, doc: &OwnedValue) -> bool {
        fn mappings(root: &OwnedValue) -> Vec<&ObjectMap> {
            let (mut found, mut nodes) = (Vec::new(), vec![root]);
            while let Some(node) = nodes.pop() {
                match node {
                    OwnedValue::Object(map) => {
                        found.push(map);
                        nodes.extend(map.iter().map(|(_, value)| value));
                    }
                    OwnedValue::Array(items) => nodes.extend(items.iter()),
                    _ => {}
                }
            }
            found
        }
        let mut node = doc;
        for name in &self.prefix {
            node = match node {
                OwnedValue::Object(map) => match map.get(name.as_str()) {
                    Some(next) => next,
                    None => return false,
                },
                _ => return false,
            };
        }
        let mut renamed = mappings(node);
        renamed.retain(|map| map.contains_key(self.old.as_str()));
        !renamed.is_empty()
            && !renamed
                .iter()
                .any(|map| map.contains_key(self.new.as_str()))
            && !mappings(doc).iter().any(|map| map.has_shadows())
    }
}

/// `. *= {..} | WRITES` for a `program` that is `. * {..} | WRITES`, `WRITES` being writes of comments
/// beside a value, style or anchors (#10128).
///
/// yq writes both to the nodes that the merge kept. Here `.` after a merge that is no write is a built
/// value, so the document lost every comment, tag and quote, and the writes their targets.
///
/// For `*`, `*+`, `*?` and `*+?` of a literal. A sequence in it is taken only where `+` appends it:
/// `*=` leaves the comments of the items it replaces. The writes name their nodes by navigation alone
/// and set a literal, since a position or the metadata of a merged node reads differently. `tag`,
/// `head_comment`, `foot_comment` and `comments` are still refused. Nor is a `style` write taken behind
/// an `explode`: with another before it, the quotes that one gave a number would make it a string.
#[cold]
#[inline(never)]
pub(super) fn merge_then_metadata(program: &Expr) -> Option<Expr> {
    /// Whether `expr` is one value made of literals, unlike `{"a": (1, 2)}`, which is two.
    fn is_one_literal(expr: &Expr, arrays: bool) -> bool {
        match strip_parens(expr) {
            Expr::Literal(_) => true,
            Expr::Negate(inner) => is_one_literal(inner, arrays),
            Expr::Array(_) => arrays && is_closed_literal(expr),
            Expr::Object(entries) => entries.iter().all(|entry| {
                matches!(entry.key, ObjectKey::Literal(_)) && is_one_literal(&entry.value, arrays)
            }),
            _ => false,
        }
    }
    fn writes_slot(write: &Expr, of: MetaSlot) -> bool {
        matches!(strip_parens(write), Expr::MetaAssign { slot, .. } if *slot == of)
    }
    let Expr::Pipe(stages) = program else {
        return None;
    };
    let (merge, writes) = stages.split_first()?;
    let Expr::Arithmetic {
        op: ArithOp::Mul(flags),
        left,
        right,
        ..
    } = strip_parens(merge)
    else {
        return None;
    };
    let taken = !(flags.only_new || flags.deep_merge_arrays || flags.clobber_tags)
        && matches!(strip_parens(left), Expr::Identity)
        && matches!(strip_parens(right), Expr::Object(_))
        && is_one_literal(right, flags.append_arrays);
    let only_metadata = writes.iter().all(|write| match strip_parens(write) {
        Expr::MetaAssign {
            target,
            slot: MetaSlot::LineComment | MetaSlot::Style | MetaSlot::Anchor | MetaSlot::Explode,
            value,
            ..
        } => {
            matches!(**value, Expr::Literal(_))
                && is_pure_navigation(target)
                && !jq::walk::any_subexpr(target, &mut |e| {
                    matches!(e, Expr::RecursiveDescentWithKeys)
                })
        }
        _ => false,
    });
    let restyles_exploded = writes
        .iter()
        .skip_while(|write| !writes_slot(write, MetaSlot::Explode))
        .any(|write| writes_slot(write, MetaSlot::Style));
    if !taken || !only_metadata || restyles_exploded || writes.is_empty() {
        return None;
    }
    let mut read = vec![Expr::CompoundAssign {
        op: AssignOp::Mul(*flags),
        path: Box::new(Expr::Identity),
        value: right.clone(),
    }];
    read.extend(writes.iter().cloned());
    Some(Expr::pipe(read))
}

/// Whether `*=` leaves the nodes of `cursor`'s document as yq's `*` does: one with no anchor, which
/// yq drops from a node it merges into and `*=` keeps, and no tag of YAML's own (`!!set`, `!!str`),
/// which yq rewrites with the type. [`for_document`] has ruled out a merge key.
fn keeps_its_nodes_when_merged<W: AsRef<[u64]> + Clone>(cursor: YamlCursor<'_, W>) -> bool {
    let index = cursor.index();
    if index.has_anchors() {
        return false;
    }
    if !index.has_explicit_tags() {
        return true;
    }
    let mut pending = vec![cursor];
    while let Some(node) = pending.pop() {
        if index
            .get_tag(node.bp_position())
            .is_some_and(|tag| tag.starts_with("!!") || tag.starts_with("!<"))
        {
            return false;
        }
        let mut child = node.first_child();
        while let Some(at) = child {
            child = at.next_sibling();
            pending.push(at);
        }
    }
    true
}

/// `(PATH | select(key | TEST) | key) = NAME` for a `program` that is `(PATH | key | select(TEST)) =
/// NAME`, or several of them in a pipe, whose targets are paths to no node here and so wrote nothing
/// (#10223). `|=` is read the same way.
///
/// Only where the rename is yq's, with the document's presentation: `PATH` is fields and `.[]`, with a
/// `..` as its last step or none, `TEST` is a [`key_test`], and `NAME` a scalar literal or, for `|=`, a
/// sum of `.` and strings. A key that is no string is text here, which that sum tells from yq's, so
/// it needs a test that only strings pass.
#[cold]
#[inline(never)]
fn selected_key_renames(program: &Expr) -> Option<Expr> {
    fn joins_strings(name: &Expr) -> bool {
        match strip_parens(name) {
            Expr::Identity | Expr::Literal(Literal::String(_)) => true,
            Expr::Arithmetic {
                op: ArithOp::Add,
                left,
                right,
                ..
            } => joins_strings(left) && joins_strings(right),
            _ => false,
        }
    }
    fn rename(write: &Expr) -> Option<Expr> {
        let (path, name, is_update) = match write {
            Expr::Assign { path, value } => (path, value, false),
            Expr::Update { path, filter } => (path, filter, true),
            _ => return None,
        };
        let mut stages = Vec::new();
        flat_stages(path, &mut stages);
        let at = stages
            .iter()
            .position(|stage| matches!(stage, Expr::Builtin(Builtin::Key)))?;
        let (steps, selects) = (&stages[..at], &stages[at + 1..]);
        let (last, front) = steps.split_last()?;
        let steps_down = |step: &Expr| match step {
            Expr::Field(name) => !name.contains(['*', '?']) && name != "<<",
            Expr::Iterate => true,
            _ => false,
        };
        if selects.is_empty()
            || !front.iter().all(|step| steps_down(step))
            || !(steps_down(last) || matches!(last, Expr::RecursiveDescent))
        {
            return None;
        }
        let mut target: Vec<Expr> = steps.iter().map(|&step| step.clone()).collect();
        let mut only_strings = false;
        for select in selects {
            let Expr::Builtin(Builtin::Select(cond)) = select else {
                return None;
            };
            let (test, strings) = key_test(cond)?;
            only_strings |= strings;
            target.push(Expr::Builtin(Builtin::Select(Box::new(test))));
        }
        target.push(Expr::Builtin(Builtin::Key));
        let is_literal =
            matches!(strip_parens(name), Expr::Literal(name) if !matches!(name, Literal::Null));
        if !(is_literal || (is_update && only_strings && joins_strings(name))) {
            return None;
        }
        Some(Expr::MetaAssign {
            target: Box::new(Expr::pipe(target)),
            slot: MetaSlot::KeyName,
            value: name.clone(),
            is_update,
        })
    }
    let mut stages = Vec::new();
    flat_stages(program, &mut stages);
    let renames = stages.into_iter().map(rename).collect::<Option<Vec<_>>>()?;
    Some(Expr::pipe(renames))
}

/// `cond`, a test of a key node `.`, as the test of its member that reads `key`, and whether only
/// strings pass it: `==` and `!=` with a string, under `and`, `or` and `not`. A string that a null
/// key's text matches is refused, since yq's null equals no string.
fn key_test(cond: &Expr) -> Option<(Expr, bool)> {
    match cond {
        Expr::Paren(inner) => {
            let (test, strings) = key_test(inner)?;
            Some((Expr::Paren(Box::new(test)), strings))
        }
        Expr::And(l, r) => {
            let ((l, in_l), (r, in_r)) = (key_test(l)?, key_test(r)?);
            Some((Expr::And(Box::new(l), Box::new(r)), in_l || in_r))
        }
        Expr::Or(l, r) => {
            let ((l, in_l), (r, in_r)) = (key_test(l)?, key_test(r)?);
            Some((Expr::Or(Box::new(l), Box::new(r)), in_l && in_r))
        }
        Expr::Pipe(stages) => {
            let (test, negations) = stages.split_first()?;
            let negates = |stage: &Expr| matches!(strip_parens(stage), Expr::Not);
            if negations.is_empty() || !negations.iter().all(negates) {
                return None;
            }
            let mut read = vec![key_test(test)?.0];
            read.extend(negations.iter().cloned());
            Some((Expr::pipe(read), false))
        }
        Expr::Compare {
            op: op @ (jq::CompareOp::Eq | jq::CompareOp::Ne),
            left,
            right,
        } => {
            let key = Box::new(Expr::Builtin(Builtin::Key));
            let (text, left, right) = match (strip_parens(left), strip_parens(right)) {
                (Expr::Identity, Expr::Literal(Literal::String(text))) => {
                    (text.to_string(), key, right.clone())
                }
                (Expr::Literal(Literal::String(text)), Expr::Identity) => {
                    (text.to_string(), left.clone(), key)
                }
                _ => return None,
            };
            let matches_any = |of: &[&str]| of.iter().any(|name| jq::yq_match_key(name, &text));
            if matches_any(&["", "~", "null", "Null", "NULL"]) {
                return None;
            }
            let strings = *op == jq::CompareOp::Eq
                && text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && !matches_any(&["true", "True", "TRUE", "false", "False", "FALSE"]);
            let op = *op;
            Some((Expr::Compare { op, left, right }, strings))
        }
        _ => None,
    }
}

thread_local! {
    static READINGS: RefCell<Option<Readings>> = const { RefCell::new(None) };
}

/// Read `filter`, whose program runs as `program`, in the other ways too. `in_place` is the one
/// reading made from the program itself.
pub(super) fn set(
    filter: &str,
    extensions: bool,
    vars: &[(&str, &OwnedValue)],
    program: &Expr,
    in_place: Option<Expr>,
) {
    let finish = |parsed: std::result::Result<jq::Program, jq::ParseError>| {
        let parsed = parsed.ok()?;
        let parsed = union_of_writes_in_turn(&parsed.expr).unwrap_or(parsed.expr);
        let mut read = jq::substitute_vars_yq(&parsed, vars.iter().copied());
        jq::resolve_func_calls_yq(&mut read).ok()?;
        Some(read)
    };
    let writes = jq::walk::any_subexpr(program, &mut |e| matches!(e, Expr::MetaAssign { .. }));
    let shares = reads_another_document(program) || writes_alias(program);
    let by_stages = (writes && !shares)
        .then(|| finish(jq::parse_yq_metadata_by_select(filter, extensions)))
        .flatten()
        .filter(|read| read != program)
        .or_else(|| selected_key_renames(program));
    let may_write_keys =
        filter.contains("key") && (filter.contains("|=") || filter.contains("with"));
    let own_keys = (may_write_keys && !shares)
        .then(|| finish(jq::parse_yq_own_key_writes(filter, extensions)))
        .flatten()
        .filter(|read| read != program && renames_in_stages(read))
        // A run that changed its program in any other way keeps it.
        .filter(|_| {
            let mode = jq::ParserMode::Yq;
            finish(jq::parse_program_with_mode_and_extensions(
                filter, mode, extensions,
            ))
            .is_some_and(|plain| plain == *program)
        });
    let descent_keys = DescentKeyWrite::of(program);
    READINGS.set(
        (by_stages.is_some() || own_keys.is_some() || in_place.is_some() || descent_keys.is_some())
            .then(|| Readings {
                program: program.clone(),
                by_stages,
                own_keys,
                in_place,
                descent_keys,
            }),
    );
}

/// Whether every key rename of `program` is a stage of it. One left in the body of another update
/// (`.m[] |= with(.x; key = "q" | . = 3)`) runs once per node, and meets its own new name, or leaves
/// the anchor behind, where two of the nodes are aliases of one.
fn renames_in_stages(program: &Expr) -> bool {
    fn is_rename(e: &Expr) -> bool {
        matches!(e, Expr::MetaAssign { slot, .. } if *slot == MetaSlot::KeyName)
    }
    let mut stages = Vec::new();
    flat_stages(program, &mut stages);
    stages
        .iter()
        .all(|stage| is_rename(stage) || !jq::walk::any_subexpr(stage, &mut is_rename))
}

/// What `cursor`'s document is evaluated by in place of `expr`, if anything.
pub(super) fn for_document<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    READINGS.with_borrow(|readings| {
        let readings = readings.as_ref()?;
        if succinctly::yaml::may_hold_merge_keys(cursor) {
            return None;
        }
        let by_stages = readings
            .by_stages
            .as_ref()
            .filter(|_| !cursor.index().has_aliases());
        let in_place = readings
            .in_place
            .as_ref()
            .filter(|_| !cursor.index().is_json_sourced())
            .filter(|read| {
                // A fold's reading is one update, a merge's a pipe.
                !matches!(read, Expr::Pipe(_)) || keeps_its_nodes_when_merged(cursor)
            });
        let read = by_stages
            .or(readings.own_keys.as_ref())
            .or(in_place)
            .or_else(|| {
                let write = readings.descent_keys.as_ref()?;
                let doc = (!cursor.index().has_aliases())
                    .then(|| generic_to_owned_cursor::<YqSemantics, _>(&cursor).ok())
                    .flatten()?;
                write.renames_in(&doc).then_some(&write.read)
            })?;
        match expr {
            // The `-o` encoder is piped on.
            Expr::Pipe(stages) if stages.len() == 2 && stages[0] == readings.program => {
                Some(Expr::pipe(vec![read.clone(), stages[1].clone()]))
            }
            expr => (*expr == readings.program).then(|| read.clone()),
        }
    })
}
