//! An assignment whose left side reads a computed value through a path that may be missing
//! (`(.c | tag) = R`, #8199). yq creates `.c` as it reads the left side, before it runs `R`, and
//! then has nothing of the document to write to. The evaluator creates nothing there, so `R` found
//! no `c` (`(.c | tag) = (.c | error(.))` exited 0 where yq raises `null`). A program that is only such
//! an assignment is run with `.c |= .` before it, which creates what a write to `.c` itself would.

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

fn is_plain_field(stage: &Expr) -> bool {
    matches!(stage, Expr::Field(name) if !name.contains(['*', '?']))
}

/// The path `.c` that the left side `(.c | tag)` reads its value through: fields and indexes from
/// the start, then one reader.
fn read_through(target: &Expr) -> Option<Vec<&Expr>> {
    let mut stages = Vec::new();
    flat_stages(target, &mut stages);
    let reader = stages.pop()?;
    let creatable = |stage: &&Expr| {
        is_plain_field(stage) || matches!(stage, Expr::Index { idx, key: None } if *idx >= 0)
    };
    (reads_a_value(reader) && !stages.is_empty() && stages.iter().all(creatable)).then_some(stages)
}

/// Whether `value` raises and answers just where yq's does once `created` is there: a literal or
/// fields and readers under `=` (`plain`), or an `error` on a node `created` passes through (on a
/// node that is not there it raises `aborted` in yq and answers nothing here).
fn follows_yq(value: &Expr, created: &[&Expr], plain: bool) -> bool {
    let mut stages = Vec::new();
    flat_stages(value, &mut stages);
    if let [Expr::Literal(_)] = stages[..] {
        return plain;
    }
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
/// and nothing else. `None` for any other program: a later or an earlier stage would see the extra
/// write (a `line` read after it can answer `0`, a `null` with a tag of its own would become a
/// mapping, and comments below the root would be lost), and so would an `error(line)` in `R`.
#[cold]
#[inline(never)]
pub(super) fn create_read_through_path(program: &Expr) -> Option<Expr> {
    let (path, value, plain) = match program {
        Expr::Assign { path, value } => (path, value, true),
        Expr::CompoundAssign {
            op: AssignOp::Add,
            path,
            value,
        } => (path, value, false),
        _ => return None,
    };
    let created = read_through(path)?;
    if !follows_yq(value, &created, plain) || jq::walk::uses_position_builtins(program) {
        return None;
    }
    let creating = Expr::Update {
        path: Box::new(Expr::pipe(created.into_iter().cloned().collect())),
        filter: Box::new(Expr::Identity),
    };
    Some(Expr::pipe(vec![creating, program.clone()]))
}
