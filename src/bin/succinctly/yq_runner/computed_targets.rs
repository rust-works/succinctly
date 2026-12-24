//! An assignment whose left side reads a computed value through a path that may be missing
//! (`(.c | tag) = R`, #8199). yq creates `.c` as it reads the left side, before it runs `R`, and
//! then has nothing of the document to write to. The evaluator creates nothing there, so `R` found
//! no `c` (`(.c | tag) = (.c | error(.))` exited 0 where yq raises `null`). The program is run with
//! `.c |= .` before such a stage, which creates what the assignment to `.c` itself would.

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

/// `program` with `PATH |= .` before each stage `(PATH | READER) = R` or `+= R` of its own pipe.
/// `None` for a program with no such stage. Not inside an operand, a binding or a collect, where yq
/// creates nothing or does so only without `--eval-all`.
#[cold]
#[inline(never)]
pub(super) fn create_read_through_paths(program: &Expr) -> Option<Expr> {
    let stages = match program {
        Expr::Pipe(stages) => &stages[..],
        lone => std::slice::from_ref(lone),
    };
    let mut out: Vec<Expr> = Vec::with_capacity(stages.len() + 1);
    for stage in stages {
        let written = match strip_parens(stage) {
            Expr::Assign { path, value } => Some((path, value, true)),
            Expr::CompoundAssign {
                op: AssignOp::Add,
                path,
                value,
            } => Some((path, value, false)),
            _ => None,
        };
        let created = written.and_then(|(path, value, plain)| {
            read_through(path).filter(|created| follows_yq(value, created, plain))
        });
        if let Some(created) = created {
            out.push(Expr::Update {
                path: Box::new(Expr::pipe(created.into_iter().cloned().collect())),
                filter: Box::new(Expr::Identity),
            });
        }
        out.push(stage.clone());
    }
    (out.len() > stages.len()).then(|| Expr::pipe(out))
}
