//! Running the program over one input: the M2 stream, the cursor routes and the owned one.

use super::*;

/// Evaluate the expression against an input value, handing each output to
/// `on_value` the moment the evaluator produces it (#1653).
///
/// Replaced the eager `evaluate_input`, which collected a whole input's
/// results into a `Vec` and returned them for the caller to write
/// afterwards; once every call site streamed, that function had no callers
/// left and was removed rather than kept as a second, divergent copy of the
/// same per-variant materialization.
///
/// Real jq is a lazy generator, so a filter that writes to stdout *and*
/// triggers a stderr side effect (`debug`, `stderr`, `halt_error`) or raises
/// mid-stream interleaves the two in real time. Collecting first cannot
/// reproduce that ordering however the writes are buffered -- every stderr
/// write has already happened before the first stdout write runs -- which is
/// why `--unbuffered`'s per-write `flush()` alone never fixed it.
///
/// `on_value` is handed the same `&mut ErrorSink` this function holds, rather
/// than capturing it: the writer needs it for `route_write_error`, and the
/// borrow checker cannot see that the two uses never overlap in time.
///
/// `on_value` returns `false` to stop the generator (a write error the caller
/// is already reporting). An uncaught error is reported to `sink` and yields
/// no values, so evaluation continues with the next input the way jq does and
/// `sink` drives the exit code (#355) -- but it is reported *after* the
/// outputs that preceded it have been written, which is what makes
/// `1, error("x"), 3` print `1` before its diagnostic like jq.
///
/// The filter `.` is answered without a cursor at all (#5624): the input is handed on as it is,
/// so there is no bridge document to materialize from. Everything below describes the other
/// programs, which are evaluated against one.
///
/// A per-item materialization failure (`materialize_stream_item`'s
/// `sink.materialize` calls) is defense-in-depth rather than reachable in
/// practice: `cursor` is always rooted in `input.to_json_input_bridge()`/
/// `input.to_json_jq_preserve()` (#2852), a fresh serialization of an
/// already-decoded `OwnedValue` -- a Rust `String`, which by construction
/// cannot hold an undecodable byte sequence, and whose escapes this crate's
/// own serializer writes. Same argument `eval_generic.rs`'s
/// textually-similar bridge relies on (search "defense-in-depth" there).
/// Kept as a reported diagnostic rather than an `unwrap()` so a real
/// failure, if that invariant is ever violated, surfaces as an ordinary
/// `EvalError` instead of a panic.
enum InputDoc {
    /// `--preserve-input`: text carries no bridge token, indexed like any
    /// ordinary document.
    Preserve(String, JsonIndex),
    /// The reindex bridge's own text, paired with its flagged index
    /// (`OwnedValue::input_bridge_doc`).
    Bridge(succinctly::jq::ReindexedDoc),
}

impl InputDoc {
    pub(super) fn root(&self) -> JsonCursor<'_> {
        match self {
            Self::Preserve(text, index) => index.root(text.as_bytes()),
            Self::Bridge(doc) => doc.root(),
        }
    }
}

/// The bridge document of an owned input (see [`InputDoc::Bridge`]); the one place it is built, so
/// a test can count the inputs that needed one (#5624). An error for an input whose text no index
/// can hold (#7425).
fn bridge_doc_of(
    input: &OwnedValue,
) -> core::result::Result<succinctly::jq::ReindexedDoc, EvalError> {
    #[cfg(test)]
    bridge_docs::bump();
    input.try_input_bridge_doc()
}

/// `generic_to_owned_checked`'s nesting ceiling ([`check_nesting_depth`]) applied to a value that is
/// handed on without being converted (#5624): every container level is held to it, and the walk stops at
/// the first level that is not, so a deeper value costs no more than the ceiling. A scalar is held to
/// nothing (#6631): it recurses no deeper, and the ceiling counts containers.
fn check_output_nesting(value: &OwnedValue, depth: usize) -> core::result::Result<(), EvalError> {
    match value {
        OwnedValue::Array(items) => {
            check_nesting_depth(depth)?;
            items
                .iter()
                .try_for_each(|item| check_output_nesting(item, depth + 1))
        }
        OwnedValue::Object(fields) => {
            check_nesting_depth(depth)?;
            fields
                .values()
                .try_for_each(|item| check_output_nesting(item, depth + 1))
        }
        _ => Ok(()),
    }
}

/// Whether `expr` is the filter `.` -- on its own, in parentheses, or as every stage of a pipe --
/// whose answer is its input unchanged (#5624).
fn is_identity_filter(expr: &jq::Expr) -> bool {
    match expr {
        jq::Expr::Identity => true,
        jq::Expr::Paren(inner) => is_identity_filter(inner),
        jq::Expr::Pipe(stages) => {
            !stages.as_slice().is_empty() && stages.as_slice().iter().all(is_identity_filter)
        }
        _ => false,
    }
}

#[cfg(test)]
pub(super) fn evaluate_input_streaming(
    input: &OwnedValue,
    expr: &jq::Expr,
    _context: &EvalContext,
    at: &ErrorAt<'_>,
    sink: &mut ErrorSink,
    output_config: &OutputConfig,
    on_value: &mut dyn FnMut(&mut ErrorSink, OwnedValue) -> Result<bool>,
) -> Result<()> {
    evaluate_input_streaming_via(
        input,
        expr,
        _context,
        at,
        sink,
        output_config,
        OwnedRoute::Off,
        on_value,
    )
    .map(|_| ())
}

/// Runs `expr` over a document no [`JsonIndex`] can hold (#7425), read into a tree by
/// [`unindexable_document_value`] and evaluated where it is, as the owned evaluator evaluates a
/// `--stream` event; a document that reader refuses is reported to `sink` as the lazy route
/// reports a malformed one, which words it as jq's parser does.
pub(super) fn evaluate_unindexable_document(
    bytes: &[u8],
    expr: &jq::Expr,
    context: &EvalContext,
    at: &ErrorAt<'_>,
    sink: &mut ErrorSink,
    output_config: &OutputConfig,
    on_value: &mut dyn FnMut(&mut ErrorSink, OwnedValue) -> Result<bool>,
) -> Result<()> {
    match unindexable_document_value(bytes) {
        Ok(value) => evaluate_input_streaming_via(
            &value,
            expr,
            context,
            at,
            sink,
            output_config,
            OwnedRoute::Always,
            on_value,
        )
        .map(|_| ()),
        Err(error) => {
            sink.report(DiagStyle::Jq, &error, &at.resolve());
            Ok(())
        }
    }
}

/// The route `run_jq` gives an input that is already a tree (#5681, #5764): a
/// `--stream` event or a `-R` line (`events`, `raw_line`) always reads it where it is; the array
/// `--stream -s` slurps (`slurped_stream_array`) does so only for a program the owned evaluator
/// answers without re-indexing, as does a `--seq` record the queue converted (#6620,
/// `where_answered`: the caller's [`DoorMemory`] still has the door open); anything else is
/// written out and read through its own index.
pub(super) fn owned_route_for(events: bool, raw_line: bool, where_answered: bool) -> OwnedRoute {
    if events || raw_line {
        OwnedRoute::Always
    } else if where_answered {
        OwnedRoute::WhereAnswered
    } else {
        OwnedRoute::Off
    }
}

/// The route of a record the main loop pops off the input queue (#5498, #6620): a `--stream` event
/// is read where it is, a `--seq` record that is not slurped is too for a program the owned
/// evaluator answers (while `door` has not seen enough declines to close, [`DoorMemory`]), and
/// anything else reads its own index.
pub(super) fn queue_record_route(args: &JqCommand, door: &DoorMemory) -> OwnedRoute {
    // #7567: a `--stream-errors` event is one too (it takes the slot a `-R` line takes in the
    // document loop, which is `false` here). Written out and indexed, each event cost its path's
    // length, so the closes of a document nested `n` deep cost `O(n^2)`.
    owned_route_for(
        args.stream,
        args.stream_errors,
        args.seq && !args.slurp && door.is_open(),
    )
}

/// [`evaluate_input_streaming_via`] for a record the main loop popped off the input queue, over
/// the route [`queue_record_route`] picks, with the outcome counted by `door` (#6620).
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_queue_record(
    args: &JqCommand,
    door: &mut DoorMemory,
    input: &OwnedValue,
    expr: &jq::Expr,
    context: &EvalContext,
    at: &ErrorAt<'_>,
    sink: &mut ErrorSink,
    output_config: &OutputConfig,
    on_value: &mut dyn FnMut(&mut ErrorSink, OwnedValue) -> Result<bool>,
) -> Result<()> {
    let outcome = evaluate_input_streaming_via(
        input,
        expr,
        context,
        at,
        sink,
        output_config,
        queue_record_route(args, door),
        on_value,
    )?;
    door.note(outcome);
    Ok(())
}

/// How [`evaluate_input_streaming_via`] reads an input that is already a tree.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum OwnedRoute {
    /// Written out as JSON, indexed and read through its cursor.
    Off,
    /// Evaluated where it is (#5681), re-indexing only the stages the owned evaluator declines.
    Always,
    /// [`Self::Always`] for a program the owned evaluator answers without re-indexing, and
    /// [`Self::Off`] for any other (#5764).
    WhereAnswered,
}

/// What [`evaluate_input_streaming_via`] did with the owned door for one input (#6620).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum DoorOutcome {
    /// The door was not asked: the route is not [`OwnedRoute::WhereAnswered`], or the program was
    /// answered before any route (`.`, `--preserve-input`).
    NotAsked,
    /// [`OwnedRoute::WhereAnswered`] evaluated the program.
    Answered,
    /// [`OwnedRoute::WhereAnswered`] found no door for the program, and the input was read through
    /// its own index.
    Declined,
}

/// How many records in a row [`OwnedRoute::WhereAnswered`] may decline before a stream stops
/// asking for a while (#6620).
pub(super) const DOOR_DECLINES_BEFORE_CLOSING: u8 = 4;
/// How many records the door stays closed for the first time, and at most (it doubles each time
/// the record that follows is declined too).
pub(super) const DOOR_FIRST_CLOSE: u32 = 64;
pub(super) const DOOR_LONGEST_CLOSE: u32 = 1 << 16;

/// What a stream that reads its records one at a time remembers of [`OwnedRoute::WhereAnswered`]
/// (#6620).
///
/// A program the owned evaluator's doors do not answer is declined by the records it declines, and
/// each decline costs the doors' look at the record: 2-6% of a `--seq` run's time on a 7950X and
/// an M4 Pro (`[.id,.name]`, `keys`). A run of declines closes the door for a stretch of records,
/// which read through their own index as they did before the door; the record that follows the
/// stretch asks again, and a decline of it closes the door for twice as long, up to
/// [`DOOR_LONGEST_CLOSE`]. A record the door answers ends the run and the backoff, so a stream
/// whose records the program answers in some shapes and declines in others (`if type == "array"
/// then .[0] else keys end`) gets the door back when its records change shape, and one that never
/// is answered asks about once in 65,536 records. Closing is only a choice of route: both routes
/// print the same.
#[derive(Default)]
pub(super) struct DoorMemory {
    declined_in_a_row: u8,
    /// Records still to read without asking; the door is open at 0.
    pub(super) closed_for: u32,
    /// How long the door closes for next time (0 reads as [`DOOR_FIRST_CLOSE`]).
    next_close: u32,
}

impl DoorMemory {
    pub(super) fn is_open(&self) -> bool {
        self.closed_for == 0
    }

    /// Counts the record just evaluated, which [`Self::is_open`] decided the route of.
    pub(super) fn note(&mut self, outcome: DoorOutcome) {
        match outcome {
            DoorOutcome::NotAsked => self.closed_for = self.closed_for.saturating_sub(1),
            DoorOutcome::Answered => {
                self.declined_in_a_row = 0;
                self.next_close = DOOR_FIRST_CLOSE;
            }
            DoorOutcome::Declined => {
                self.declined_in_a_row += 1;
                if self.declined_in_a_row >= DOOR_DECLINES_BEFORE_CLOSING {
                    self.closed_for = self.next_close.max(DOOR_FIRST_CLOSE);
                    self.next_close = (self.closed_for * 2).min(DOOR_LONGEST_CLOSE);
                    // The record that asks again is declined or not on its own.
                    self.declined_in_a_row = DOOR_DECLINES_BEFORE_CLOSING - 1;
                }
            }
        }
    }
}

/// Evaluates `expr` over one input that is already a tree and hands each answer to `on_value`.
/// Returns what it did with the owned door (#6620), which the caller's [`DoorMemory`] counts.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_input_streaming_via(
    input: &OwnedValue,
    expr: &jq::Expr,
    _context: &EvalContext,
    at: &ErrorAt<'_>,
    sink: &mut ErrorSink,
    output_config: &OutputConfig,
    owned_route: OwnedRoute,
    on_value: &mut dyn FnMut(&mut ErrorSink, OwnedValue) -> Result<bool>,
) -> Result<DoorOutcome> {
    // #2852: `to_json()` always reformats a `NumberLiteral` to jq's own
    // spelling -- before this, every call site here reindexed through it
    // unconditionally, silently reformatting this one input value's own
    // numbers regardless of `--preserve-input` (a document read via the
    // `input`/`inputs` builtin themselves was unaffected, since those
    // resolve from an already-materialized queue that never reaches this
    // function or either `to_json` variant).
    //
    // #2874: the *choice* now reads off the one convention value rather than
    // an independent bool. The `to_json*` family itself deliberately stays
    // outside a `JsonConvention`-keyed mapping: `to_json_at_depth` hardcodes
    // jq's escape table for all three of its callers, so `to_json_yq` is
    // "`Preserve` numbers + *jq* escaping", and keying the family on the
    // enum would assert an equivalence that does not hold. See
    // `OwnedValue::to_json_yq`'s own doc comment.
    //
    // #2877: `to_json_input_bridge`, not `to_json` -- a document `nan`/
    // `Infinity` is a bare non-finite `Float` here, and the printer's
    // `null`/`DBL_MAX` substitutions would re-read as a real `null` and a
    // finite literal. The bridge variant writes the reindex tokens the
    // reparse already decodes. The `--preserve-input` arm keeps
    // `to_json_jq_preserve` (see that variant's doc comment for why).
    //
    // #3034: only the bridge variant's text is indexed as bridge text
    // (`JsonIndex::build_reindex`), the one index its tokens decode under.
    // `to_json_jq_preserve` writes no token, so its text is indexed like any
    // document. `input_bridge_doc` pairs the bridge text with its flagged
    // index (`OwnedValue::input_bridge_doc`'s own doc comment) so this site
    // can't forget the flag the way a hand-rolled `to_json_input_bridge` +
    // `JsonIndex::build_reindex` pair could.
    let preserve = output_config.convention.preserves_source_values();
    // #5624: the filter `.` answers its input, so there is nothing to evaluate -- writing the value
    // out, indexing the text and converting the cursor's answer back (about 9,000 instructions for
    // a 35-byte `--stream` event) only to hand the same value on. `--preserve-input` writes its own
    // text and keeps the route.
    if !preserve && is_identity_filter(expr) {
        // The two gates every output here goes through (see below), applied to the value itself:
        // the nesting ceiling `materialize_stream_item`'s checked conversion holds an answer to,
        // which a value that is never converted would otherwise skip (a `--seq -s` record of 256
        // empty arrays is 257 levels with the slurp wrapper, and is refused), then the tree depth.
        if let Err(e) = check_output_nesting(input, 0).and_then(|()| input.check_tree_depth()) {
            sink.report(DiagStyle::Jq, &e, &at.resolve());
            return Ok(DoorOutcome::NotAsked);
        }
        on_value(sink, input.clone())?;
        return Ok(DoorOutcome::NotAsked);
    }
    let mut write_err: Option<anyhow::Error> = None;
    // What `OwnedRoute::WhereAnswered` did (#6620).
    let outcome = std::cell::Cell::new(DoorOutcome::NotAsked);
    // Hands one answer to the writer: `None` is nothing to write (genuinely no value, or a failure
    // or halt the caller stops the generator on). No depth gate: this runner writes under jq's
    // conventions, whose writers print what lies past jq's print depth as `<skipped: too deep>`, so
    // a value built past the tree ceiling is printed as jq prints it and never refused here (#5554).
    let mut deliver = |sink: &mut ErrorSink, item: Option<OwnedValue>| -> bool {
        match item {
            None => true,
            Some(v) => match on_value(sink, v) {
                Ok(keep_going) => keep_going,
                Err(e) => {
                    write_err = Some(e);
                    false
                }
            },
        }
    };
    // The evaluator asserts `MAX_VALUE_TREE_DEPTH` where it splices a built
    // value back into the AST (`last(f)`, `+=`, `//=`) or renders one for
    // `error(...)`, with no `Result` to thread that through (#5526). Caught
    // here, like the lazy route's nets, as the ordinary error exit-5 report
    // `reduce` already gets from `check_tree_depth`; any other panic still
    // unwinds.
    let evaluated = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !preserve {
            // #5681: the value is already a tree, so the filter reads it where it is.
            match owned_route {
                OwnedRoute::Always => {
                    return jq::eval_generic::eval_each_owned_input(expr, input, &mut |v| {
                        deliver(sink, Some(v))
                    });
                }
                // #5764: `None` is a program no door answers, with nothing delivered.
                OwnedRoute::WhereAnswered => {
                    if let Some(control) =
                        jq::eval_generic::eval_each_owned_input_if_answered(expr, input, &mut |v| {
                            deliver(sink, Some(v))
                        })
                    {
                        outcome.set(DoorOutcome::Answered);
                        return control;
                    }
                    outcome.set(DoorOutcome::Declined);
                }
                OwnedRoute::Off => {}
            }
        }
        let doc = if preserve {
            let text = input.to_json_jq_preserve();
            // #7425, #7537: no index holds a text of 4 GiB or more with more than 2^31 values.
            // Every shorter one is built in place (`JsonIndex::try_build`).
            let index = if JsonIndex::can_index(text.len()) {
                JsonIndex::build(text.as_bytes())
            } else if let Some(index) = JsonIndex::try_build(text.as_bytes()) {
                index
            } else {
                return Some(jq::Control::Error(EvalError::resource_limit(
                    jq::index_ceiling_message(text.len()),
                )));
            };
            InputDoc::Preserve(text, index)
        } else {
            match bridge_doc_of(input) {
                Ok(doc) => InputDoc::Bridge(doc),
                // #7425: an input whose text no index holds is read where it is, by the owned
                // evaluator, whose own bridge refuses only a stage it would have to index it for.
                Err(_) => {
                    return jq::eval_generic::eval_each_owned_input(expr, input, &mut |v| {
                        deliver(sink, Some(v))
                    });
                }
            }
        };
        let cursor = doc.root();
        jq::eval_generic::eval_each_with_cursor_prechecked::<JqSemantics, _>(
            expr,
            cursor,
            &mut |result| {
                // Mirror `evaluate_bytes_streaming_cursor`: a conversion failure (#5785) or `halt`/
                // `halt_error` (#8534) inside a lazy item stops the generator once any value
                // produced before it is delivered, without counting what `on_value` reports.
                let reports_before = sink.report_count();
                let item = materialize_stream_item(result, sink, at);
                let stopped = sink.report_count() != reports_before || sink.halted().is_some();
                deliver(sink, item) && !stopped
            },
        )
    }));
    let control = match evaluated {
        Ok(control) => control,
        Err(payload) => {
            let Some(message) = depth_guard_panic_message(&*payload) else {
                std::panic::resume_unwind(payload);
            };
            Some(jq::Control::Error(EvalError::resource_limit(message)))
        }
    };
    // The control is reported *before* any write error is surfaced. The eager
    // path reported it during evaluation, i.e. always before the caller's
    // write loop could fail; returning `Err` first here would let an I/O
    // failure swallow the evaluator's own diagnostic (review finding).
    match control {
        None => {}
        Some(jq::Control::Error(e)) => sink.report(DiagStyle::Jq, &e, &at.resolve()),
        Some(jq::Control::Break(label)) => sink.report_break(DiagStyle::Jq, &label, &at.resolve()),
        // `halt`/`halt_error` (#791): not a diagnostic, so no `sink.report*`
        // call -- matching the eager path's own `Halt` arm.
        Some(jq::Control::Halt(code)) => sink.request_halt(code),
    }
    if let Some(e) = write_err {
        return Err(e);
    }
    Ok(outcome.get())
}

/// One streamed output as an `OwnedValue`, or `None` when there is nothing to
/// write (a decode failure already reported to `sink`, or an empty result).
///
/// Carries the per-variant materialization the eager `evaluate_input` used to
/// do inline (removed in #1653, once every call site streamed), for exactly
/// the variants a *single* sink item can be.
///
/// That is a strictly smaller set than `GenericResult`'s: a sink item is
/// always a `GenericItem`, and `generic_item_to_result` maps its variants
/// onto `One`/`OneCursor`/`Owned`/`LazyKeys`/`LazyIndexRange`/`LazySeq`/
/// `LazyObject` and nothing else. The remaining eight -- `None`, `Error`, `Break`, `Halt`, and
/// the four multi-value shapes -- are therefore unreachable *by
/// construction*, not merely unlikely, so they share one arm rather than
/// eight speculative ones that could never run (an earlier draft spelled all
/// eight out, which read as real handling and left a dozen permanently
/// uncovered lines behind). A control never arrives as an item either: it is
/// returned as the `Flow`'s own outcome and reported by the caller.
fn materialize_stream_item<V: succinctly::jq::document::DocumentValue>(
    result: GenericResult<V>,
    sink: &mut ErrorSink,
    at: &ErrorAt<'_>,
) -> Option<OwnedValue> {
    match result {
        // #2299: `generic_to_owned_checked` (`eval_generic::to_owned_checked`),
        // not the plain `generic_to_owned` this file's other call sites use
        // -- that one panics past `MAX_NESTING_DEPTH` deliberately (it's the
        // evaluator's own hot-path recursion guard, not meant to be
        // `try`/`catch`-able), but this is a CLI-output boundary with no
        // filter evaluation left to protect, the same reasoning
        // `json_bytes_to_owned_value_checked` already applies on the input
        // side. Confirmed live: `--slurp`'s own extra array-wrapping level
        // pushed an otherwise-safe 255-deep document one level past the
        // ceiling here specifically, panicking (exit 101) instead of
        // reporting a clean, catchable error.
        GenericResult::One(v) => sink.materialize(
            DiagStyle::Jq,
            generic_to_owned_checked::<JqSemantics, _>(&v),
            &at.resolve(),
        ),
        GenericResult::OneCursor(c) => sink.materialize(
            DiagStyle::Jq,
            generic_to_owned_checked::<JqSemantics, _>(
                &succinctly::jq::document::DocumentCursor::value(&c),
            ),
            &at.resolve(),
        ),
        GenericResult::Owned(v) => Some(v),
        // Same fallback reasoning the eager path's `LazyKeys` arm carried:
        // a fast-pathed `keys | length` never reaches this boundary, so this
        // only fires for bare `keys`/`keys_unsorted`. Sort iff `sorted`
        // (#683), matching eager `Keys`.
        GenericResult::LazyKeys {
            fields,
            sorted,
            collapse,
        } => {
            let keys = sink.materialize(
                DiagStyle::Jq,
                if sorted {
                    sorted_effective_keys_shared(&fields, collapse)
                } else {
                    effective_keys_shared(&fields, collapse)
                },
                &at.resolve(),
            )?;
            Some(OwnedValue::Array(
                keys.into_iter().map(OwnedValue::String).collect(),
            ))
        }
        GenericResult::LazyIndexRange(len) => Some(OwnedValue::Array(
            (0..len).map(|i| OwnedValue::Int(i as i64)).collect(),
        )),
        GenericResult::LazySeq(seq) => match seq.materialize_atomic::<JqSemantics>() {
            Ok(v) => Some(v),
            Err(jq::Control::Error(e)) => {
                sink.report(DiagStyle::Jq, &e, &at.resolve());
                None
            }
            Err(jq::Control::Break(label)) => {
                sink.report_break(DiagStyle::Jq, &label, &at.resolve());
                None
            }
            Err(jq::Control::Halt(code)) => {
                sink.request_halt(code);
                None
            }
        },
        GenericResult::LazyObject(obj) => sink.materialize(
            DiagStyle::Jq,
            obj.materialize_atomic::<JqSemantics>(),
            &at.resolve(),
        ),
        // The eight shapes a sink item provably never takes (see this
        // function's doc comment). `None` rather than `unreachable!()` so a
        // future regression cannot take the process down -- but it would drop
        // values rather than print them, so the trade is stated here instead
        // of being dressed up as a graceful fallback it is not.
        GenericResult::None
        | GenericResult::Error(_)
        | GenericResult::Break(_)
        | GenericResult::Halt(_)
        | GenericResult::Many(_)
        | GenericResult::ManyCursor(_)
        | GenericResult::ManyOwned(_)
        | GenericResult::Partial(..) => None,
    }
}

/// One printable result, in whichever representation the evaluator already
/// had it in (#3009).
///
/// `GenericResult` arrives in two shapes: some arms carry cursors into the
/// source document, which `JqValue` exists to print lazily, and others
/// (`Owned`, `ManyOwned`, `Partial`, the sorted-`keys` arm) carry a finished
/// `OwnedValue`. Those used to be converted into `JqValue` via
/// `JqValue::try_from_owned` before printing -- a full rebuild of a tree that
/// was already owned, freeing each source map and allocating the destination
/// one, which since #3000's layout change lands in a different allocator bin
/// and shows up as peak RSS. This enum lets each shape reach its own writer
/// instead.
///
/// Deliberately *not* a new `JqValue::Owned` variant, which would have been
/// the smaller diff: `JqValue` is `pub`, matched across nine files, and
/// `src/jq/lazy.rs` alone answers ~19 questions about it through `_ =>`
/// wildcards (`is_truthy`, `as_str`, `as_i64`, `length`, ...). Every one of
/// those would compile clean and answer *wrongly* for an owned arm --
/// `is_truthy`'s `_ => true` is a wrong `-e` exit code, `as_str`'s
/// `_ => None` silently drops `-r`. A print-path optimisation must not be
/// able to move `-r`/`-e` semantics at all. Here the compiler checks every
/// destructure, and there are only two of them plus the sink closure.
#[derive(Debug)]
pub(super) enum OutputItem<'a, W = Vec<u64>> {
    /// A result that is (or contains) a cursor into the source document.
    Lazy(JqValue<'a, W>),
    /// A result the evaluator already materialised.
    Owned(OwnedValue),
}

/// One M2 output, handed to the caller's writer. Named so the `&mut dyn`
/// spelling below stays inside clippy's `type_complexity` budget.
pub(super) type JqValueSink<'a, 'w> =
    dyn FnMut(&mut ErrorSink, OutputItem<'a>) -> Result<bool> + 'w;

/// Writes the newline jq puts after every top-level output value. Generic
/// over `W: core::fmt::Write` so the same function works as
/// `GenericResult::stream_json`'s `on_value` callback whether the concrete
/// writer is a `String` buffer or an `FmtWriter` (#1576) -- a closure value
/// has one fixed concrete signature, which the two call sites below don't
/// share.
fn write_result_newline<W: core::fmt::Write>(w: &mut W) -> core::fmt::Result {
    w.write_char('\n')
}

/// Whether `expr` is guaranteed to produce *at most one* top-level result
/// (#1576) -- the extra condition `can_json_fast_path` requires on top of
/// `can_use_m2_streaming`'s own AST whitelist, jq-only. See
/// `evaluate_m2_fast_path_cursor`'s own doc comment for why this matters: that
/// function falls back to the general path on any detected malformation,
/// which is only safe when a *later* result's failure can't follow
/// already-written earlier ones. "Safe" here means no *stdout* written
/// before the failure; a program that also writes stderr as it runs is
/// excluded separately by [`m2_has_stderr_effect`] (#3470).
///
/// `Expr::Iterate` (`.[]`) and `Builtin::Select` are the two exclusions --
/// the base whitelist's own only multi-result-capable shapes (a fanning
/// `cond` can republish `select`'s input more than once). Everything else
/// admitted by `can_use_m2_streaming` produces exactly one result by
/// construction: `map`/`sort`/`sort_by`/`unique`/`unique_by`/`reverse`/
/// `keys_unsorted` each build one array; `min`/`min_by`/`max`/`max_by`
/// pick one value; `first`/`last`/`nth` bound themselves to one result
/// (or none) regardless of what their own body could otherwise yield --
/// including a body containing `.[]`, which is why those three don't
/// recurse into their inner expression here at all, unlike
/// `can_use_m2_streaming`'s own recursion for the same shapes (that
/// recursion answers a different question: whether the inner shape can
/// stream a cursor at all, not how many results the outer wrapper emits).
pub(super) fn m2_json_fallback_safe(expr: &Expr) -> bool {
    match expr {
        Expr::Iterate => false,
        Expr::Builtin(Builtin::Select(_)) => false,
        Expr::Pipe(exprs) => exprs.iter().all(m2_json_fallback_safe),
        Expr::Optional(inner) | Expr::Paren(inner) => m2_json_fallback_safe(inner),
        Expr::FirstExpr(_)
        | Expr::LastExpr(_)
        | Expr::NthExpr { .. }
        | Expr::Builtin(
            Builtin::FirstStream(_) | Builtin::LastStream(_) | Builtin::NthStream(_, _),
        ) => true,
        // `limit(n; ...)` can yield up to `n` results, unlike `first`/
        // `last`/`nth` above -- `Expr::Limit` isn't safe here even though
        // `can_use_m2_streaming` allows it.
        Expr::Limit { .. } => false,
        // `IndexExpr` (a computed index, `.[expr]`) is excluded, unlike
        // `Index` (a fixed literal index) -- confirmed live (#1576 review)
        // that a computed index target/key can itself raise mid-stream
        // after already producing output (`test_computed_index_*_streams_
        // prefix_*` in `tests/jq_cli_tests.rs`), which falling back on
        // would duplicate the already-written prefix rather than replace
        // it. `can_use_m2_streaming` still allows it for yq, whose own
        // gate doesn't fall back on error at all.
        Expr::Identity | Expr::Field(_) | Expr::Index { .. } => true,
        Expr::Builtin(
            Builtin::Sort
            | Builtin::SortBy(_)
            | Builtin::Unique
            | Builtin::UniqueBy(_)
            | Builtin::Min
            | Builtin::MinBy(_)
            | Builtin::Max
            | Builtin::MaxBy(_)
            | Builtin::Reverse,
        ) => true,
        Expr::Builtin(Builtin::Map(_)) => true,
        // `keys_unsorted` (`GenericResult::LazyKeys`) writes through
        // `stream_lazy_keys_json` (`src/jq/stream.rs`), a separate writer
        // from `JsonCursor::stream_json`'s buffering (#1576 review) --
        // confirmed live that it doesn't yet detect a malformed key the
        // way `stream_json_pretty`'s object arm does (`keys_unsorted` on
        // `{invalid}` silently answers `[]` instead of erroring), so its
        // own fallback-safety hasn't been established. Excluding it here
        // routes it to the general path unconditionally, not just on a
        // detected error -- a well-scoped follow-up, not something this
        // change needs to fix.
        Expr::Builtin(Builtin::KeysUnsorted) => false,
        _ => false,
    }
}

/// Whether `expr` contains a builtin whose effect lands on stderr as it runs:
/// `stderr`, `debug`, `debug(msg)` (#3470).
///
/// [`evaluate_m2_fast_path_cursor`] falls back to the general path on *any* detected
/// error, and re-evaluates the whole document there. [`m2_json_fallback_safe`]
/// only guarantees that nothing reached stdout before the failure; it says
/// nothing about stderr, so a shape it admits (`first(.[("x"|stderr)])`,
/// `sort_by(("x"|stderr) | error("e"))`, `map(.[("x"|debug)])`) would run its
/// side effect once on the fast path and again on the fallback. jq runs it
/// once. Such programs are rare, so they take the general path outright rather
/// than teaching the fast path to tell a malformed document from a genuine
/// evaluation error.
///
/// `halt_error` is not listed: a halt returns from the fast path before the
/// fallback check, so it never runs twice.
pub(super) fn m2_has_stderr_effect(expr: &Expr) -> bool {
    succinctly::jq::walk::any_subexpr(expr, &mut |node| {
        matches!(
            node,
            Expr::Builtin(Builtin::Stderr | Builtin::Debug | Builtin::DebugMsg(_))
        )
    })
}

/// Whether `expr` contains `recurse(f; cond)` (#4095).
///
/// The shared M2 gate admits a gated `recurse(.[]?; cond)` because yq mode's evaluator delivers each
/// kept node as a live cursor. jq mode's collecting route keeps the owned walk (a `cond` is answered
/// from the tree there), so a wrapper the fast path admits without looking inside (`map`, `last`,
/// `nth`) gets owned items, whose writer prints a number beyond the `f64` range as `null`
/// (`[[1e1000]] | map(recurse(.[]?; true))` printed `[[null],null]` where jq prints `1E+1000`).
/// Such a program takes the general path, as it did before the gate knew the builtin.
pub(super) fn m2_has_recurse_cond(expr: &Expr) -> bool {
    succinctly::jq::walk::any_subexpr(expr, &mut |node| {
        matches!(node, Expr::Builtin(Builtin::RecurseCond(_, _)))
    })
}

/// How deep a document may nest for [`colored_stream_safe`] to vouch for it:
/// well inside the 256 levels past which the materializing writer refuses.
const COLORED_STREAM_MAX_DEPTH: usize = 128;

/// Whether `json` is a document whose `-C` render the streaming printers give
/// the same bytes, and the same refusals, as the materializing writer `-C`
/// used to render every record with (#5415). `false` is "not proven", never
/// "malformed": such a document is rendered the old way, which is correct for
/// any input. A sufficient test, made in one pass per document:
///
/// - every string is one the materializer decodes: each `\` escape is a
///   valid one, and no `\u` names a surrogate. The streaming printers echo a
///   string's source text, so an unpaired surrogate (`"\ud800"`, #1247) would
///   print where the materializer refuses it;
/// - nesting stays within [`COLORED_STREAM_MAX_DEPTH`], where the materializer
///   refuses past 256 with a diagnostic of its own and the printers past 384
///   with another (#1818, #2850);
/// - no word other than `true`, `false` and `null` stands as a value: jq reads
///   `nan`, `NaN`, `sNaN12` and `Infinity` as numbers (#2877). The streamers
///   print a NaN as a plain `null` where the colorizer needs the marker to
///   color it as jq does (#3413), and echo `Infinity` under `--preserve-input`.
///   Outside a string the letters of those three words and an exponent's `E`
///   are the only ones allowed, and an `n` is followed by a `u`, not an `a`.
pub(super) fn colored_stream_safe(json: &[u8]) -> bool {
    let mut depth = 0usize;
    let mut at = 0;
    while let Some(&byte) = json.get(at) {
        at += 1;
        match byte {
            b'"' => loop {
                // An unterminated string is the old route's to report.
                let Some(len) = json[at..].iter().position(|&b| b == b'"' || b == b'\\') else {
                    return false;
                };
                at += len;
                if json[at] == b'"' {
                    at += 1;
                    break;
                }
                match json.get(at + 1) {
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => at += 2,
                    Some(b'u') => {
                        let Some(hex) = json.get(at + 2..at + 6) else {
                            return false;
                        };
                        let surrogate =
                            hex[0] | 0x20 == b'd' && matches!(hex[1] | 0x20, b'8'..=b'f');
                        if surrogate || !hex.iter().all(u8::is_ascii_hexdigit) {
                            return false;
                        }
                        at += 6;
                    }
                    _ => return false,
                }
            },
            b'[' | b'{' => {
                depth += 1;
                if depth > COLORED_STREAM_MAX_DEPTH {
                    return false;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            b'n' if json.get(at).is_some_and(|b| b | 0x20 == b'a') => return false,
            b if b.is_ascii_alphabetic()
                && !matches!(
                    b,
                    b't' | b'r' | b'u' | b'e' | b'f' | b'a' | b'l' | b's' | b'n' | b'E'
                ) =>
            {
                return false;
            }
            _ => {}
        }
    }
    true
}

/// Evaluate one JSON document through the M2 fast path (#1576): stream
/// straight from `GenericResult`'s cursors instead of the materializing
/// `generic_result_to_jq_values`/`print_json` stack that feeds
/// [`evaluate_bytes_streaming_cursor`]. Only reached when the caller's own
/// `can_json_fast_path` (AST shape + flags) already holds -- which,
/// crucially, only admits expressions [`m2_json_fallback_safe`] confirms
/// produce *at most one* top-level result (`map`/`sort`/etc., plain
/// navigation, `keys_unsorted`, `first`/`last`/`nth` -- never `.[]`/
/// `Iterate` or `select`, which can yield several).
///
/// Returns `Ok(true)` when the result was written (or a genuine `halt`/
/// `halt_error` was requested) and the caller should move to the next
/// document; `Ok(false)` when this path detected a malformed/undecodable
/// document and deliberately wrote *nothing*, so the caller should fall
/// back to the general [`evaluate_bytes_streaming_cursor`] path for this one
/// document instead of reporting from here.
///
/// **Why fall back rather than report directly** (#1576 review): jq's own
/// `print_json`/`to_owned_cursor`/`DistinctKeyCursors` stack has
/// accumulated years of issue-specific, sometimes deliberately
/// *inconsistent* malformed-input handling (#1641 raises on a bad *value*,
/// and since #3265 leaves none of that record on stdout; #1676 wants zero
/// output for a bad *delimiter*; #1642's `DisplayKeyGuard` catches a narrower colliding-
/// decode-failure-key case none of this writer's checks replicate) --
/// re-deriving every one of those exactly in this new writer is its own,
/// separately-scoped effort. Falling back to the already-correct general
/// path for the rare malformed case keeps this fast path's own contract
/// simple (validate then write, or write nothing) while still getting
/// every one of those existing behaviors for free, at the cost of
/// re-evaluating the one malformed document twice.
///
/// **Atomicity for the happy path** (#2066): real jq's array construction
/// is all-or-nothing -- `[1,2,"x"]|map(.+1)` prints nothing to stdout,
/// only the stderr diagnostic, verified against the regression that fix
/// closed (`map(.)` on `[1, {"bad": xyz123}]` used to print a garbled
/// `[1,{"bad":` prefix before erroring). `GenericResult::stream_json`'s
/// `LazySeq` arm streams from cursors as it goes, which is fine for yq --
/// its own cursor-streaming path already accepts a partial prefix on a
/// later element's decode failure as a settled trade
/// (`stream_maybe_colored`'s own doc comment, #1641/#1679) -- so this
/// buffers a `LazySeq` result locally and only copies it to `out` (or
/// falls back) once fully resolved. The non-`LazySeq` branch is safe
/// *without* its own buffer here for the same reason: `m2_json_fallback_
/// safe` guarantees at most one top-level result, and `JsonCursor::
/// stream_json` (`src/json/light.rs`) already buffers internally per
/// value for exactly this reason, or writes the value from a span it has
/// certified, checked whole first (#7271, #7346), so nothing reaches `out`
/// (the real writer, not the `FmtWriter` wrapping it) until that one result
/// is known good.
#[allow(clippy::too_many_arguments)] // one caller, one gate (`can_json_fast_path`); a struct would hide the 1:1 relationship each param has to a specific CLI flag.
pub(super) fn evaluate_m2_fast_path_cursor<'a, W: Write>(
    cursor: JsonCursor<'a>,
    expr: &jq::Expr,
    sink: &mut ErrorSink,
    out: &mut W,
    indent: IndentSpec,
    sort_keys: bool,
    numbers: JsonConvention,
    color: Option<&ColorScheme>,
    exit_status: bool,
    had_output: &mut bool,
    last_output: &mut Option<OwnedValue>,
    pre_canonical_scan: Option<succinctly::json::light::PreCanonicalScan<'a>>,
) -> Result<bool> {
    if let Some(pre_scan) = pre_canonical_scan {
        if color.is_none() && expr.is_identity() {
            let mut writer = FmtWriter::new(out);
            match cursor.stream_json_with_pre_scan(
                &mut writer,
                indent,
                sort_keys,
                numbers,
                pre_scan,
            ) {
                Ok(()) => {
                    write_result_newline(&mut writer)
                        .map_err(|_| formatted_write_failure(writer.failed.take()))?;
                    *had_output = true;
                    if exit_status {
                        *last_output = Some(OwnedValue::Bool(!cursor.is_falsy()));
                    }
                    return Ok(true);
                }
                Err(succinctly::jq::stream::StreamFailure::Fmt) => {
                    return Err(formatted_write_failure(writer.failed.take()));
                }
                Err(succinctly::jq::stream::StreamFailure::Decode(_)) => {
                    return Ok(false);
                }
            }
        }
    }
    // #5497/#8330: the caller applied jq's parse-depth limit with the document's stream position.
    let result = eval_with_cursor_prechecked::<JqSemantics, _>(expr, cursor);

    // `stats.last_was_falsy` (not the value itself) is all `-e`'s own check
    // downstream ever reads out of `last_output` (`matches!(last,
    // OwnedValue::Null | OwnedValue::Bool(false))`) -- `Bool(false)` is a
    // faithful stand-in for "the real last value was falsy" regardless of
    // whether that value was actually `null` or `false`, and `Bool(true)`
    // likewise for "was truthy", regardless of the real value's own type.
    let record_exit_status = |last_output: &mut Option<OwnedValue>, stats: &StreamStats| {
        if exit_status && stats.count > 0 {
            *last_output = Some(OwnedValue::Bool(!stats.last_was_falsy));
        }
    };

    // A colored render takes a result that is one cursor into the document
    // and nothing else: every other result is owned, or a sequence of values,
    // and is streamed by a writer that spells an overflowing literal (`1e999`
    // in `map(.)?`) differently from the one `-C` used to render through. It
    // is left to the general path, which renders as `print_json` does, and
    // nothing has been written (#5415).
    if color.is_some() && !matches!(result, GenericResult::OneCursor(_)) {
        return Ok(false);
    }

    if matches!(result, GenericResult::LazySeq(_)) {
        let mut buf = String::new();
        let stats = result
            .stream_json::<_, JqSemantics>(
                &mut buf,
                indent,
                sort_keys,
                numbers,
                write_result_newline,
            )
            .map_err(|_| anyhow::anyhow!("write error"))?;
        if let Some(code) = stats.halt {
            sink.request_halt(code);
            return Ok(true);
        }
        if stats.error.is_some() {
            return Ok(false);
        }
        *had_output = *had_output || stats.count > 0;
        record_exit_status(last_output, &stats);
        out.write_all(buf.as_bytes())?;
        Ok(true)
    } else if let Some(scheme) = color {
        // #5415: the same single result, colored a block at a time on its way
        // to `out`. The streamer's own per-value buffer is still the only
        // whole-result copy; an error means it has written nothing to
        // `colored`, so dropping it unfinished discards nothing.
        let mut colored = output::JsonColorWriter::new(out, scheme);
        let stats = result
            .stream_json::<_, JqSemantics>(
                &mut colored,
                indent,
                sort_keys,
                numbers,
                write_result_newline,
            )
            .map_err(|_| formatted_write_failure(colored.take_failure()))?;
        if let Some(code) = stats.halt {
            colored.finish()?; // patchcov: coverage tolerate-line reason="unreachable: no M2-streamable program halts, so stats.halt is None here, as in the uncolored arm below (#5415)"
            sink.request_halt(code); // patchcov: coverage tolerate-line reason="unreachable: see the line above (#5415)"
            return Ok(true); // patchcov: coverage tolerate-line reason="unreachable: see the line above (#5415)"
        }
        if stats.error.is_some() {
            return Ok(false);
        }
        colored.finish()?;
        *had_output = *had_output || stats.count > 0;
        record_exit_status(last_output, &stats);
        Ok(true)
    } else {
        let mut writer = FmtWriter::new(out);
        let stats = result
            .stream_json::<_, JqSemantics>(
                &mut writer,
                indent,
                sort_keys,
                numbers,
                write_result_newline,
            )
            .map_err(|_| formatted_write_failure(writer.failed.take()))?;
        if let Some(code) = stats.halt {
            sink.request_halt(code);
            return Ok(true);
        }
        // `m2_json_fallback_safe` guarantees at most one top-level result
        // for every expression that reaches this branch, and
        // `JsonCursor::stream_json` either buffers that one result internally
        // before ever touching `writer`/`out`, or writes it from a span it has
        // certified (#7271, #7346), after which only the writer can fail -- so
        // an error here means nothing has reached `out` yet, same as the
        // `LazySeq` branch above, and falling back is equally safe.
        if stats.error.is_some() {
            return Ok(false);
        }
        *had_output = *had_output || stats.count > 0;
        record_exit_status(last_output, &stats);
        Ok(true)
    }
}

/// Evaluate against raw JSON bytes, handing each output to `on_value` the
/// moment the evaluator produces it (#1653).
///
/// The M2 counterpart of [`evaluate_input_streaming`], and deliberately not a
/// call into it: that one takes an already-materialized `OwnedValue` and
/// re-indexes it through `to_json()`/`to_json_jq_preserve()` (#2852), where
/// this streams from the `JsonIndex` the caller already built and keeps the
/// lazy [`write_output_jq_value`] writer, so a transparent filter still
/// writes raw source spans rather than materializing every output.
///
/// `on_value` returns `false` to stop the generator. `sink` is passed *into*
/// it rather than captured, so this function can keep its own `&mut` for the
/// control arms below -- the same shape `evaluate_input_streaming` uses.
pub(super) fn evaluate_bytes_streaming_cursor<'a>(
    cursor: JsonCursor<'a>,
    expr: &jq::Expr,
    at: &LazyLocation<'_, '_>,
    sink: &mut ErrorSink,
    on_value: &mut JqValueSink<'a, '_>,
) -> Result<()> {
    let mut write_err: Option<anyhow::Error> = None;
    let control = jq::eval_generic::eval_each_with_cursor_prechecked::<JqSemantics, _>(
        expr,
        cursor,
        &mut |result| {
            // A failure or halt of the result itself ends the generator once what converted before
            // it is written: jq abandons the input at its first uncaught error (#5785) and halts
            // immediately on `halt`/`halt_error` (#8534). Conversion errors bump `report_count`
            // and `halt`/`halt_error` sets `sink.halted()`, so checking both across that call is
            // the signal; what `on_value` reports afterwards is not.
            let reports_before = sink.report_count();
            let mut keep_going = true;
            emit_generic_result(result, cursor, at, sink, &mut |sink, value| {
                if !keep_going {
                    return;
                }
                match on_value(sink, value) {
                    Ok(true) => {}
                    Ok(false) => keep_going = false,
                    Err(e) => {
                        write_err = Some(e);
                        keep_going = false;
                    }
                }
            });
            let stopped = sink.report_count() != reports_before || sink.halted().is_some();
            keep_going && !stopped
        },
    );
    // Reported *before* any write error is surfaced, for the reason
    // `evaluate_input_streaming` gives at its own copy of this match: the
    // eager path reported the control during evaluation, always before the
    // caller's write loop could fail, so returning `Err` first here would let
    // an I/O failure swallow the evaluator's own diagnostic.
    match control {
        None => {}
        Some(jq::Control::Error(e)) => sink.report(DiagStyle::Jq, &e, at.get()),
        Some(jq::Control::Break(label)) => sink.report_break(DiagStyle::Jq, &label, at.get()),
        Some(jq::Control::Halt(code)) => sink.request_halt(code),
    }
    if let Some(e) = write_err {
        return Err(e);
    }
    Ok(())
}

/// How deep [`validate_cursor`] already counts a `LazySeq` element to be,
/// restated against the canonical echo scan's ceiling (#3909).
///
/// The scan stops at [`MAX_VALUE_TREE_DEPTH`] (384) and `validate_cursor` at
/// `eval_generic::MAX_NESTING_DEPTH` (256), counting each from the element's
/// own root. Starting the scan at the difference makes it refuse exactly the
/// documents `validate_cursor` refuses for depth, so it can stand in for the
/// walk without a 256-to-383-level document slipping past the check.
const LAZY_SEQ_ECHO_START_DEPTH: usize =
    MAX_VALUE_TREE_DEPTH - succinctly::jq::eval_generic::MAX_NESTING_DEPTH;

/// [`validate_cursor`] for one `LazySeq` element, with the canonical echo scan
/// as a cheaper way to the same `Ok` (#3909).
///
/// A span the scan certifies is already well-formed, canonical JSON of bounded
/// depth: it has no malformed member or delimiter, no scalar that fails to
/// decode, and no repeated key. That is everything `validate_cursor` looks for,
/// so `Ok` from the scan is `Ok` from the walk -- `canonical_span_implies_
/// validate_cursor_ok_3909` in `eval_generic.rs` holds the two to it over
/// random documents. The converse does not hold (`1.0` fails the scan and is
/// perfectly valid), which is why a refusal falls back to the walk and never
/// stands as an answer itself.
///
/// The scan is a single pass over the text and the walk builds a cursor per
/// node, which is what made `[.users]` cost 3.6x `.users`.
fn validate_lazy_seq_cursor<Wrd: Clone + AsRef<[u64]>>(
    cursor: &JsonCursor<'_, Wrd>,
) -> Result<(), EvalError> {
    if cursor
        .canonical_compact_span(LAZY_SEQ_ECHO_START_DEPTH)
        .is_some()
    {
        return Ok(());
    }
    validate_cursor::<JqSemantics, _>(cursor)
}

#[cfg(test)]
pub(super) fn generic_result_to_jq_values<'a, W: Clone + AsRef<[u64]>>(
    result: GenericResult<StandardJson<'a, W>>,
    cursor: JsonCursor<'a, W>,
    at: &LazyLocation<'_, '_>,
    sink: &mut ErrorSink,
) -> Vec<OutputItem<'a, W>> {
    let mut out = Vec::new();
    emit_generic_result(result, cursor, at, sink, &mut |_, item| out.push(item));
    out
}

/// Convert one `GenericResult` and hand each produced `OutputItem` directly to
/// `on_item`, avoiding a per-element heap `Vec` allocation on the common
/// single-output variants (`One`, `OneCursor`, `Owned`, `Lazy*`).
fn emit_generic_result<'a, W: Clone + AsRef<[u64]>>(
    result: GenericResult<StandardJson<'a, W>>,
    cursor: JsonCursor<'a, W>,
    at: &LazyLocation<'_, '_>,
    sink: &mut ErrorSink,
    on_item: &mut impl FnMut(&mut ErrorSink, OutputItem<'a, W>),
) {
    match result {
        GenericResult::One(v) => match standard_json_to_jq_value(v, &cursor) {
            Ok(jq_value) => on_item(sink, OutputItem::Lazy(jq_value)),
            Err(e) => sink.report(DiagStyle::Jq, &e, at.get()),
        },
        // OneCursor: directly use the cursor - most memory efficient for unchanged values
        GenericResult::OneCursor(c) => on_item(sink, OutputItem::Lazy(JqValue::Cursor(c))),
        GenericResult::Many(vs) => {
            for v in vs {
                match standard_json_to_jq_value(v, &cursor) {
                    Ok(jq_value) => on_item(sink, OutputItem::Lazy(jq_value)),
                    Err(e) => {
                        sink.report(DiagStyle::Jq, &e, at.get());
                        break;
                    }
                }
            }
        }
        GenericResult::ManyCursor(cs) => {
            for c in cs {
                on_item(sink, OutputItem::Lazy(JqValue::Cursor(c)));
            }
        }
        GenericResult::LazyKeys {
            fields,
            sorted: false,
            collapse,
        } => on_item(
            sink,
            OutputItem::Lazy(JqValue::LazyKeysArray { fields, collapse }),
        ),
        GenericResult::LazyKeys {
            fields,
            sorted: true,
            collapse,
        } => match sorted_effective_keys_shared(&fields, collapse) {
            Ok(keys) => on_item(
                sink,
                OutputItem::Owned(OwnedValue::Array(
                    keys.into_iter().map(OwnedValue::String).collect(),
                )),
            ),
            Err(e) => sink.report(DiagStyle::Jq, &e, at.get()),
        },
        GenericResult::LazyIndexRange(len) => {
            on_item(sink, OutputItem::Lazy(JqValue::LazyIndexRange(len)));
        }
        GenericResult::LazySeq(seq) => {
            if let Some(groups) = seq.plain_groups() {
                let groups = groups
                    .into_iter()
                    .map(|group| {
                        JqValue::Array(group.iter().copied().map(JqValue::Cursor).collect())
                    })
                    .collect();
                on_item(sink, OutputItem::Lazy(JqValue::Array(groups)));
                return;
            }
            match seq.drain_atomic() {
                Ok(elems) => {
                    let converted: Result<Vec<JqValue<'_, W>>, EvalError> = elems
                        .into_iter()
                        .map(|elem| match elem {
                            LazyElem::Cursor(c) => {
                                validate_lazy_seq_cursor(&c).map(|()| JqValue::Cursor(c))
                            }
                            LazyElem::Owned(v) => JqValue::try_from_owned(v),
                        })
                        .collect();
                    match converted {
                        Ok(out) => on_item(sink, OutputItem::Lazy(JqValue::Array(out))),
                        Err(e) => sink.report(DiagStyle::Jq, &e, at.get()),
                    }
                }
                Err(jq::Control::Error(e)) => sink.report(DiagStyle::Jq, &e, at.get()),
                Err(jq::Control::Break(label)) => {
                    sink.report_break(DiagStyle::Jq, &label, at.get());
                }
                Err(jq::Control::Halt(code)) => sink.request_halt(code),
            }
        }
        GenericResult::LazyObject(obj) => {
            let entries = obj.into_entries();
            let mut map: FieldMap<JqValue<'_, W>> = FieldMap::with_capacity(entries.len());
            for (key, elem) in entries {
                let value = match elem {
                    LazyElem::Cursor(c) => {
                        validate_lazy_seq_cursor(&c).map(|()| JqValue::Cursor(c))
                    }
                    LazyElem::Owned(v) => JqValue::try_from_owned(v),
                };
                match value {
                    Ok(value) => {
                        map.insert_shared(key, value);
                    }
                    Err(e) => {
                        sink.report(DiagStyle::Jq, &e, at.get());
                        return;
                    }
                }
            }
            on_item(sink, OutputItem::Lazy(JqValue::Object(map.into())));
        }
        GenericResult::None => {}
        GenericResult::Error(e) => sink.report(DiagStyle::Jq, &e, at.get()),
        GenericResult::Owned(v) => on_item(sink, OutputItem::Owned(v)),
        GenericResult::ManyOwned(vs) => {
            for v in vs {
                on_item(sink, OutputItem::Owned(v));
            }
        }
        GenericResult::Break(label) => sink.report_break(DiagStyle::Jq, &label, at.get()),
        GenericResult::Halt(code) => sink.request_halt(code),
        GenericResult::Partial(vs, jq::Control::Error(e)) => {
            sink.report(DiagStyle::Jq, &e, at.get());
            for v in vs {
                on_item(sink, OutputItem::Owned(v));
            }
        }
        GenericResult::Partial(vs, jq::Control::Break(label)) => {
            sink.report_break(DiagStyle::Jq, &label, at.get());
            for v in vs {
                on_item(sink, OutputItem::Owned(v));
            }
        }
        GenericResult::Partial(vs, jq::Control::Halt(code)) => {
            sink.request_halt(code);
            for v in vs {
                on_item(sink, OutputItem::Owned(v));
            }
        }
    }
}
