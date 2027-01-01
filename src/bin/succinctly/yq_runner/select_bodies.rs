//! A program that some documents are evaluated by another reading of.
//!
//! The run goes by the program as parsed. One other reading (#7069) makes the writes of a `with` or
//! `|=` body that writes metadata behind a `select` stages, as yq answers unless positions share a
//! node: not over an alias or a merge key, written or read, or in `ea`. The other (#8132) renames a
//! node's own key in a body that would drop the rename: not over a merge key, or in `ea`, and only
//! where every rename is a stage of the program ([`renames_in_stages`]). A third (#10118) writes a
//! fold over the document as the update it is ([`fold_copies::as_document_update`]), which keeps
//! the document's presentation: not over a merge key, whose mapping the update iterates in another
//! order than yq, over JSON, or in `ea`.

use super::*;
use std::cell::RefCell;

/// The run's program, and its other readings where they are other programs.
struct Readings {
    program: Expr,
    /// Metadata behind a `select` by stages.
    by_stages: Option<Expr>,
    /// Own keys renamed.
    own_keys: Option<Expr>,
    /// A fold over the document as an update of it.
    in_place: Option<Expr>,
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
        .filter(|read| read != program);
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
    READINGS.set(
        (by_stages.is_some() || own_keys.is_some() || in_place.is_some()).then(|| Readings {
            program: program.clone(),
            by_stages,
            own_keys,
            in_place,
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
            .filter(|_| !cursor.index().is_json_sourced());
        let read = by_stages.or(readings.own_keys.as_ref()).or(in_place)?;
        match expr {
            // The `-o` encoder is piped on.
            Expr::Pipe(stages) if stages.len() == 2 && stages[0] == readings.program => {
                Some(Expr::pipe(vec![read.clone(), stages[1].clone()]))
            }
            expr => (*expr == readings.program).then(|| read.clone()),
        }
    })
}
