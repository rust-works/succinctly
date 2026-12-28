//! An assignment whose left side reads a computed value through a path that may be missing
//! (`(.c | tag) = R`, #8199). yq creates `.c` as it reads the left side, before it runs `R`, and
//! then has nothing of the document to write to. The evaluator creates nothing there, so `R` found
//! no `c` (`(.c | tag) = (.c | error(.))` exited 0 where yq raises `null`). A program that is only such
//! an assignment is run with `.c |= .` before it, which creates what a write to `.c` itself would.
//! Where `R` is a literal, creating `.c` is all yq does, and `.c |= .` is run in its place (#5828).

use super::*;

/// The stages of `expr`, out of their parentheses and nested pipes. A pipe of one stage, which the
/// parser builds to mark a bracket, stays as it is.
fn flat_stages<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match strip_parens(expr) {
        Expr::Pipe(stages) if stages.len() > 1 => {
            for stage in stages {
                flat_stages(stage, out);
            }
        }
        stage => out.push(stage),
    }
}

/// Whether `stage` answers one new value for every node it is given, `null` included. Not `line`,
/// `column` or `style`: a left side that reads one evaluates its right side ahead of the write, and
/// so where a scalar in its path leaves it no target.
fn reads_a_value(stage: &Expr) -> bool {
    use Builtin::{Kind, Length, Tag, ToString};
    matches!(stage, Expr::Builtin(Tag | Kind | Length | ToString))
}

/// Whether `stage` answers one value for every node and never raises: what [`reads_a_value`] names,
/// the readers it leaves out for the right side's sake, and a literal (#5828).
fn answers_any_node(stage: &Expr) -> bool {
    use Builtin::{
        Alias, Anchor, Column, DocumentIndex, FileIndex, Filename, FootComment, HeadComment, IsKey,
        Line, LineComment, PathNoArg, Style, Type,
    };
    reads_a_value(stage)
        || matches!(
            stage,
            Expr::Literal(_)
                | Expr::Not
                | Expr::Builtin(
                    Alias
                        | Anchor
                        | Column
                        | DocumentIndex
                        | FileIndex
                        | Filename
                        | FootComment
                        | HeadComment
                        | IsKey
                        | Line
                        | LineComment
                        | PathNoArg
                        | Style
                        | Type
                )
        )
}

fn is_plain_field(stage: &Expr) -> bool {
    matches!(stage, Expr::Field(name) if !name.contains(['*', '?']))
}

/// The path `.c` that the left side `(.c | tag)` reads its value through: fields and indexes from
/// the start, then one stage, returned beside it, that `reads` takes. `None` for a path with a `<<`
/// step: the value holds a merge as the members it brought in, so its `<<` looks missing, and
/// creating one would replace the merge (`<<: *x`) with a `"<<": null`.
fn read_through(target: &Expr, reads: fn(&Expr) -> bool) -> Option<(Vec<&Expr>, &Expr)> {
    let mut stages = Vec::new();
    flat_stages(target, &mut stages);
    let reader = stages.pop()?;
    let creatable = |stage: &&Expr| {
        let merge = matches!(stage, Expr::Field(name) if name == "<<");
        (is_plain_field(stage) && !merge)
            || matches!(stage, Expr::Index { idx, key: None } if *idx >= 0)
    };
    (reads(reader) && !stages.is_empty() && stages.iter().all(creatable))
        .then_some((stages, reader))
}

/// `PATH |= .`, which creates the steps of `PATH` that are missing.
fn creating_write(created: Vec<&Expr>) -> Expr {
    Expr::Update {
        path: Box::new(Expr::pipe(created.into_iter().cloned().collect())),
        filter: Box::new(Expr::Identity),
    }
}

/// `PATH |= .` for a `program` that is `(PATH | READER) = LITERAL`, `|= LITERAL` or `+= LITERAL`
/// (#5828). The value it writes to is no node of the document and nothing in it can raise, so
/// creating `PATH` is its whole effect in yq. It runs instead of the assignment, not before it, so
/// no `line` is read after a write. `+=` adds a number or a string to any answer but a boolean.
fn literal_write_as_creation(program: &Expr) -> Option<Expr> {
    let (path, value, adds) = match program {
        Expr::Assign { path, value } => (path, value, false),
        Expr::Update { path, filter } => (path, filter, false),
        Expr::CompoundAssign {
            op: AssignOp::Add,
            path,
            value,
        } => (path, value, true),
        _ => return None,
    };
    let Expr::Literal(literal) = strip_parens(value) else {
        return None;
    };
    let (created, reader) = read_through(path, answers_any_node)?;
    let boolean = matches!(
        reader,
        Expr::Not | Expr::Builtin(Builtin::IsKey) | Expr::Literal(Literal::Bool(_) | Literal::Null)
    );
    if adds && (boolean || matches!(literal, Literal::Bool(_) | Literal::Null)) {
        return None;
    }
    Some(creating_write(created))
}

/// Whether `value` raises and answers just where yq's does once `created` is there: fields
/// and readers under `=` (`plain`), or an `error` on a node `created` passes through (on a node that
/// is not there it raises `aborted` in yq and answers nothing here).
fn follows_yq(value: &Expr, created: &[&Expr], plain: bool) -> bool {
    let mut stages = Vec::new();
    flat_stages(value, &mut stages);
    let reads = |stage: &Expr| reads_a_value(stage) || matches!(stage, Expr::Builtin(Builtin::Key));
    let raises = matches!(stages.last(), Some(Expr::Error(Some(_))));
    if raises {
        stages.pop();
    }
    let fields = stages
        .iter()
        .take_while(|stage| is_plain_field(stage))
        .count();
    let follows = if raises {
        created.starts_with(&stages[..fields])
    } else {
        plain
    };
    follows && fields > 0 && stages[fields..].iter().all(|stage| reads(stage))
}

/// `PATH |= . | program` for a `program` that is one assignment `(PATH | READER) = R`, or `+= R`,
/// and nothing else, or what [`literal_write_as_creation`] runs for it. `None` for any other program:
/// a later or an earlier stage would see the extra write (a `line` read after it can answer `0`, a
/// `null` with a tag of its own would become a mapping, and comments below the root would be lost),
/// and so would an `error(line)` in `R`.
#[cold]
#[inline(never)]
pub(super) fn create_read_through_path(program: &Expr) -> Option<Expr> {
    if let Some(creating) = literal_write_as_creation(program) {
        return Some(creating);
    }
    let (path, value, plain) = match program {
        Expr::Assign { path, value } => (path, value, true),
        Expr::CompoundAssign {
            op: AssignOp::Add,
            path,
            value,
        } => (path, value, false),
        _ => return None,
    };
    let (created, _) = read_through(path, reads_a_value)?;
    if !follows_yq(value, &created, plain) || jq::walk::uses_position_builtins(program) {
        return None;
    }
    Some(Expr::pipe(vec![creating_write(created), program.clone()]))
}
