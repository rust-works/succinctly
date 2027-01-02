//! jq-like query expressions for JSON navigation.
//!
//! This module provides a subset of jq syntax for querying JSON documents
//! using the fast cursor-based navigation provided by the JSON semi-indexing.
//!
//! # Supported Syntax
//!
//! | Expression | Meaning |
//! |------------|---------|
//! | `.` | Identity (return the whole document) |
//! | `.foo` | Access field "foo" of an object |
//! | `.[0]` | Access first element of an array |
//! | `.[-1]` | Access last element of an array |
//! | `.[]` | Iterate all elements of array/object |
//! | `.[2:5]` | Slice array from index 2 to 5 |
//! | `.[$k]`, `.[.k]`, `.[1,2]` | Index by a computed key (string key selects a field, number an element) |
//! | `.foo.bar` | Chained field access |
//! | `.foo[0].bar` | Mixed field and index access |
//! | `.foo?` | Optional access (null if missing) |
//! | `.foo, .bar` | Comma - output from both expressions |
//! | `[.foo, .bar]` | Array construction |
//! | `{foo: .bar}` | Object construction |
//! | `(.foo)` | Parentheses for grouping |
//! | `..` | Recursive descent |
//! | `null`, `true`, `false` | Literal values |
//! | `"string"` | String literal |
//! | `123`, `3.14` | Number literal |
//! | `.a + .b` | Arithmetic (+, -, *, /, %) |
//! | `.a * .b` | Recursive object merge (both jq and yq); yq also replaces on array `*`, with flag suffixes `*+`/`*?`/`*n`/`*d`/`*c` controlling merge semantics (yq mode only) |
//! | `.a == .b` | Comparison (==, !=, <, <=, >, >=) |
//! | `.a and .b` | Boolean AND |
//! | `.a or .b` | Boolean OR |
//! | `not` | Boolean NOT |
//! | `.a // .b` | Alternative (default if falsy) |
//! | `if .a then .b else .c end` | Conditional |
//! | `try .a catch .b` | Error handling |
//! | `error("msg")` | Raise error |
//! | `.a = value` | Simple assignment |
//! | `.a \|= filter` | Update assignment |
//! | `.a += value` | Compound assignment (+=, -=, *=, /=, %=) |
//! | `.a //= value` | Alternative assignment (set if null/false) |
//! | `del(.a)` | Delete field/element |
//!
//! # Example
//!
//! ```
//! use succinctly::jq::{parse, eval, JqSemantics, QueryResult};
//! use succinctly::json::{JsonIndex, StandardJson};
//!
//! let json = br#"{"users": [{"name": "Alice"}, {"name": "Bob"}]}"#;
//! let index = JsonIndex::build(json);
//! let cursor = index.root(json);
//!
//! // Get first user's name
//! let expr = parse(".users[0].name").unwrap();
//! match eval::<Vec<u64>, JqSemantics>(&expr, cursor) {
//!     QueryResult::One(StandardJson::String(s)) => {
//!         assert_eq!(s.as_str().unwrap().as_ref(), "Alice");
//!     }
//!     _ => panic!("unexpected result"),
//! }
//!
//! // Get all user names
//! let expr = parse(".users[].name").unwrap();
//! match eval::<Vec<u64>, JqSemantics>(&expr, cursor) {
//!     QueryResult::Many(names) => {
//!         assert_eq!(names.len(), 2);
//!     }
//!     _ => panic!("unexpected result"),
//! }
//! ```

/// The pattern that tests an [`OwnedValue`] for null, however it was spelled (ADR-0028, #2802): a plain
/// `OwnedValue::Null` pattern misses the `~`, `Null`, `NULL` and empty nulls yq mode keeps.
/// `owned_null!(A | B)` is null, `A` or `B` in one flat pattern (an `owned_null!() | A` would nest
/// an or-pattern inside another). Declared before the modules, so all of them can use it.
macro_rules! owned_null {
    ($($also:pat_param)|*) => {
        $crate::jq::OwnedValue::Null
            | $crate::jq::OwnedValue::SpelledScalar($crate::jq::ScalarKind::Null, _)
            $(| $also)*
    };
}

/// [`owned_null!`](owned_null) for a boolean: `true`, `false`, or the `True`, `TRUE`, `False` and `FALSE`
/// yq mode keeps. [`OwnedValue::as_bool`] reads which of the two it is.
macro_rules! owned_bool {
    ($($also:pat_param)|*) => {
        $crate::jq::OwnedValue::Bool(_)
            | $crate::jq::OwnedValue::SpelledScalar(
                $crate::jq::ScalarKind::True | $crate::jq::ScalarKind::False,
                _,
            )
            $(| $also)*
    };
}

/// What is not truthy, however it was spelled: a null or a `false`. The pattern form of
/// `!value.is_truthy()`.
macro_rules! owned_falsy {
    () => {
        $crate::jq::OwnedValue::Null
            | $crate::jq::OwnedValue::Bool(false)
            | $crate::jq::OwnedValue::SpelledScalar(
                $crate::jq::ScalarKind::Null | $crate::jq::ScalarKind::False,
                _,
            )
    };
}

/// [`owned_null!`](owned_null) for a `StandardJson`: `null`, or a null the reindex bridge carried with
/// its YAML spelling (#9106).
macro_rules! json_null {
    ($($also:pat_param)|*) => {
        $crate::json::light::StandardJson::Null
            | $crate::json::light::StandardJson::Spelled($crate::jq::ScalarKind::Null, _)
            $(| $also)*
    };
}

/// #9968: internal and unstable, `pub` only for the `succinctly` binary crate.
#[doc(hidden)]
pub use del_place::yq_end_dels_at_root;

mod array_index;
mod c_builtin_identity;
mod collect_object;
mod deferred_bind;
mod del_place;
pub mod document;
mod element_run;
// Only the `std` build reads the environment; a `no_std` build parses the builtin and refuses it.
mod encoder_comments;
#[cfg(all(unix, feature = "std"))]
mod environ;
#[cfg_attr(not(feature = "std"), allow(dead_code))]
mod envsubst;
mod error;
pub mod escape;
mod eval;
pub mod eval_generic;
mod expr;
mod glob;
mod go_base64;
#[doc(hidden)]
pub use go_base64::{go_base64_decode, GoBase64Error};
mod go_print;
#[cfg(feature = "regex")]
mod go_regex;
mod go_sort;
mod go_time;
mod input_lines;
mod json_fast;
// ADR-0033's parser half (#7987 step 3): unused until the CLI's reader model is entered at step 5,
// and then shared by `fromjson` and `--argjson`.
#[allow(dead_code)]
pub(crate) mod jv_parse;
pub(crate) use eval_generic::key_text_may_mislead;
pub(crate) use eval_generic::SiblingShape;
#[doc(hidden)]
pub use eval_generic::{pin_anchor_scope_jq, AnchorScopePin};
#[doc(hidden)]
pub use json_fast::{parse_plain, parse_plain_stream};
pub(crate) use json_fast::{
    parse_plain_at, parse_plain_sized, parse_plain_transpose_at, plain_value_end,
    PLAIN_END_MAX_DEPTH,
};
mod key_index;
#[doc(hidden)]
pub mod key_spelling;
mod lazy;
mod local_zone;
mod locale_time;
mod math;
mod node_text;
#[cfg(feature = "regex")]
mod onig_ffi;
mod parse_message;
mod parser;

// #5223: the register-carrying path-mode interpreter, reachable only from
// `succinctly dev jq-path-mode` and its own tests.
#[doc(hidden)]
pub mod path_mode;
mod prepared;
mod presentation_bridge;
#[doc(hidden)]
pub mod presentation_src;
pub mod resolve;
mod shell_nfkd;
mod slice;
#[doc(hidden)]
pub use slice::literal_slice_range;
pub mod stream;
mod tail_call;
#[doc(hidden)]
pub mod tostring_style;
pub mod utf8_document;
// Copy-on-write instrumentation for the shared containers (#2999). Compiled
// under `std`/`test` like `util::select_stats`; the wrappers' call sites are
// gated on `share-stats` (or `test`).
#[cfg(any(feature = "std", test))]
pub mod share_stats;
mod value;
pub mod walk;
#[doc(hidden)]
pub mod write_snapshot;
mod yq_datetime;
mod yq_eval_text;
mod yq_xml;

pub use error::{BinOp, Control, ErrorKind, EvalError, EvalErrorPayload};
pub(crate) use eval::json_truthiness;
pub(crate) use eval::nonfinite_yaml_spelling;
#[cfg(feature = "std")]
pub use eval::set_debug_line_renderer;
pub(crate) use eval::{last_reduce, last_unbox};
// #5306: `json::light` decodes a `group_by` group with the evaluator's own JSON materializer.
pub(crate) use eval::to_owned as to_owned_standard_json;
pub use eval::{
    alias_identity, bound_def, enter_document_index_scope, enter_every_document_read_scope,
    enter_file_index_scope, enter_file_names_scope, enter_fresh_result_scope,
    enter_result_origin_scope, enter_security_scope, enter_shared_nodes_scope,
    enter_source_positions_scope, eval, eval_documents_together, eval_lenient,
    eval_owned_with_file_index, expr_key, is_alias_sensitive_assign, nonfinite_display_string,
    nonfinite_literal_display, substitute_named_args, substitute_vars, sync_aliased_paths,
    sync_merged_mappings, sync_merged_members, with_stack_budget, with_value_depth_on_stack_floor,
    DefScope, EvalSemantics, EveryDocumentReadScope, FileIndexScope, FileNamesScope, JqSemantics,
    KeptNode, MergedMapping, MergedMember, MergedSlot, MergedSource, OverriddenMember, QueryResult,
    SecurityScope, SharedNodesScope, SourcePositionsScope, VisibleDef, YqSemantics,
};
// #9427: `--split-exp` evaluates a JSON-sourced `--eval-all` result with `line`/`column` = 0.
#[doc(hidden)]
pub use eval::enter_json_result_origin_scope;
// #8462: the CLI driver replays runtime self-delete RemovalOps onto CommentTree.
pub use eval::{
    eval_full, eval_full_prechecked, eval_owned_scalar_fast, eval_reindexed_document,
    with_stderr_muted,
};
#[doc(hidden)]
pub use eval::{
    yq_array_sub_indices, yq_resolve_slice_expr_range, yq_sort_permutation, yq_unique_indices,
};
#[doc(hidden)]
pub use eval::{yq_self_delete_log, RemovalOp};
// #8315: the call machine is on by default in the library too; this is its opt-out.
pub use path_mode::set_call_machine;
// #8322: a run-scoped handle so a caller evaluating one program many times compiles it once.
pub use prepared::{prepare, Prepared};
// #8354: the CLI's tests sample small arrays through it.
#[doc(hidden)]
pub use array_index::set_cap as set_array_index_cap;
// #8141: the yq CLI driver evaluates such a metadata write's right side for a target with no node.
#[doc(hidden)]
pub use eval::reads_no_input_and_has_no_effect;
// #9337: it evaluates a metadata `|=` that reads where it stands from the target's document.
#[doc(hidden)]
pub use eval::needs_path_context;
// #9314: it expands a metadata target across unions and pipes around unions.
#[doc(hidden)]
pub use eval::yq_meta_target_branches;
// #10240: it names the items a write through an array subtraction lands on.
#[doc(hidden)]
pub use eval::yq_array_subtract_kept;
// #10215: it resolves a write that selects by `parent` or `path` where the evaluator does not.
#[doc(hidden)]
pub use eval::yq_places_select;
// #8141: the yq CLI driver reads an integer's `tag` as `!!int` in a metadata right side it places.
#[cfg(feature = "std")]
#[doc(hidden)]
pub use eval_generic::computed_int_tag;
// #8180: the yq CLI driver asks a metadata write behind stages that keep an empty list empty.
#[doc(hidden)]
pub use eval_generic::{
    yq_empty_rhs_harmless, yq_is_small_scalar, yq_keeps_empty_after_empty, yq_keeps_empty_list,
    yq_navigates_only, yq_raising_env_read, yq_refused_style,
};
// #4712, #9645: the CLI's comment passes and position tracker resolve targets as the evaluator does.
#[doc(hidden)]
pub use eval_generic::{
    enter_yq_position_sources_scope, set_yq_line_updates, set_yq_rebuilt_rhs,
    yq_update_selects_by_position, YqPositionSourcesScope,
};
// #8174: the CLI driver decides once per program whether `with_entries` over an alias may raise.
#[cfg(feature = "std")]
#[doc(hidden)]
pub use eval::{alias_stage_may_read_after_write, alias_stage_may_refuse_after_write};
#[doc(hidden)]
pub use eval::{enter_alias_refusal_scope, AliasRefusalScope};
// #9131: the CLI driver says, per document, whether an update's `del(line)` may delete its node.
#[doc(hidden)]
pub use eval::{enter_yq_unshared_document_scope, yq_dels_by_metadata, YqUnsharedDocumentScope};
// #10047: the CLI driver says, per file, whether a `select` of a write target may collect `key`.
#[doc(hidden)]
pub use eval::{enter_yq_plain_keys_scope, yq_selects_by_collected_key, YqPlainKeysScope};
// #9447: the CLI driver moves the writes inside a program's operands to the front, per document.
#[cfg(feature = "std")]
#[doc(hidden)]
pub use eval::{yq_hoist_inner_writes, yq_writes_inside};
// #9128: the CLI driver opens the empty-stage scope once per program.
#[doc(hidden)]
pub use eval::{enter_yq_run_reemit_scope, YqRunReemitScope};
// #9086: the CLI driver decides once per program whether `setpath`'s path count runs.
#[doc(hidden)]
pub use eval::{enter_yq_setpath_uncounted_scope, YqSetpathUncounted};
// #8199: the CLI driver decides once per program whether a `..` target creates what it walks.
#[doc(hidden)]
pub use eval::{enter_yq_descent_creation_scope, YqDescentCreation};
// #10082: the CLI driver decides once per program whether it is one write that iterates and selects.
#[doc(hidden)]
pub use eval::{enter_yq_lone_write_scope, YqLoneWrite};
// #7154, #7180: the CLI driver decides once per program whether per-node yq origin tracking runs.
#[cfg(feature = "std")]
#[doc(hidden)]
pub use eval::eval_documents_together_presenting_formatted;
#[doc(hidden)]
pub use eval::{eval_documents_together_presenting, eval_documents_together_with_origins};
#[doc(hidden)]
pub use eval_generic::{enter_yq_origin_tracking_scope, YqOriginTrackingScope};
#[doc(hidden)]
pub use eval_generic::{eval_each_with_cursor_and_origins, ResultOrigin};
// #8059: the CLI driver names the program's tail write once the program is complete.
#[doc(hidden)]
pub use eval::{enter_yq_tail_write_scope, YqTailWriteScope};
// #9421: the CLI driver evaluates and presents the program this returns.
#[doc(hidden)]
pub use eval::without_yq_own_target_reads;
// #8963: CLI routes that peel outer yq `as` bindings stamp inner empty-LHS fallbacks lexically.
#[doc(hidden)]
pub use eval::{substitute_var_expr_yq, substitute_vars_yq};
// #7859: the CLI driver decides once per program whether any node can have an effect.
#[doc(hidden)]
pub use eval::enter_program_effects_scope;
#[doc(hidden)]
pub use eval::format_yq_props_from_tree;
// #8167: the yq CLI driver decides once per program whether its calls can have an effect.
#[doc(hidden)]
pub use eval::set_yq_calls_are_pure;
#[doc(hidden)]
pub use eval::{
    yq_encoder_prints_leading_block, yq_encoder_reads_spelling, yq_encoder_writes_comments,
};
#[doc(hidden)]
pub use eval_generic::format_yq_encoder_from_tree;
// #6925: Go's `strconv.Quote` and `url.QueryUnescape` over bytes, for the CLI's `-p uri`.
#[doc(hidden)]
pub use eval::{go_query_unescape, go_quote_bytes};
// #6925: yq's key glob and `parseInt`, for the CLI's `-p props` decoder, which follows the paths
// yq's traversal does.
#[doc(hidden)]
pub use eval::yq_parse_int64;
// #8013: which sequence index a yq `omit` key removes, shared with the CLI's comment-keeping route.
#[doc(hidden)]
pub use eval::{yq_lower_omit_keys_meta, yq_omit_sequence_index};
// #8262: how yq's `omit`/`pick` match a mapping key, shared with the CLI's comment-keeping route.
#[doc(hidden)]
pub use eval::{YqMatchNode, YqScalarNode};
// #8020: whether a yq `select` condition can read a node differently on the owned value.
#[doc(hidden)]
pub use eval::{
    yq_climbs_as_nodes, yq_condition_reads_differently_on_owned, yq_condition_shape_needs,
    yq_owned_document, OwnedDocumentShape,
};
// #8054: whether a yq write target selects by node metadata; #8105: whether an `--eval-all` `del()` is
// answered over the whole list.
#[doc(hidden)]
pub use eval::{yq_del_walks_together, yq_target_selects_by_node_metadata};
// #8234: the write the CLI keeps the presentation of when yq never reads a right side.
#[doc(hidden)]
pub use eval::yq_unread_rhs_write;
#[doc(hidden)]
pub use eval_generic::collect_int_mapping_keys;
#[doc(hidden)]
pub use eval_generic::{
    eval_yaml_documents_together, yq_bad_int_spelling, yq_comment_tree_json_int_error,
    yq_cursor_json_int_error, yq_cursor_json_int_error_msg_at_depth, yq_elems_json_int_error,
    yq_lazy_object_json_int_error, yq_materialize_lazy_seq_checked, yq_owned_json_int_error_msg,
    yq_owned_json_int_error_msg_with, yq_tagged_json_scalar,
};
#[doc(hidden)]
pub use glob::yq_match_key;
// #6560: the CLI's switch for reading `$ENV` once; `std` only, like the `thread_local!` behind it.
#[cfg(feature = "std")]
pub use eval::snapshot_environment;
// `input`/`inputs`/`input_line_number`'s CLI-facing seam (#723) -- only
// exists under `eval.rs`'s own `#[cfg(feature = "std")]` gate (a `thread_local!`
// backing store needs `std`, and there is no meaningful "remaining input
// stream" to seed under a `no_std` embedding with no CLI driver anyway).
#[cfg(feature = "std")]
pub use eval::seed_remaining_inputs_with_line_highs;
#[cfg(feature = "std")]
pub use eval::{
    clear_input_reads, count_reads_past_end, current_input_location, hold_reads_past_end,
    input_reads, pop_input, pop_remaining_input, repeat_input_fault_at_end, seed_remaining_inputs,
    seed_remaining_inputs_from, seed_remaining_inputs_with_error,
    seed_remaining_inputs_with_errors, set_input_read_hook, InputPop, InputProducer, InputReads,
    ProducedInput, UNKNOWN_INPUT_LINE,
};
// #7472: per-value line tables that stay at 8 bytes an entry past 2^32 lines.
pub use input_lines::{LineHighs, LineTable};
// `input_queue_is_active` exists under both gates (a `const fn` returning
// `false` without `std`), so `eval_generic` can consult it unconditionally.
pub use eval::input_queue_is_active;
// #7029: the text a `--split-exp` file is named after.
pub use eval::yq_node_scalar_text;
// #9480: exact index grouping for yq `group_by` presentation replay.
#[doc(hidden)]
pub use eval::yq_group_by_indices;
// #6923: what `-e` reads under an `-o=<format>` encoder.
pub use encoder_comments::{
    clear_toml_decoder_comments, edit_xml_decoder_comments, push_toml_decoder_comments,
    set_xml_decoder_comments, TomlCommentMembers, TomlCommentNode, XmlCommentEntry,
    XmlCommentMembers, XmlCommentNode,
};
#[doc(hidden)]
pub use eval::yq_cursor_no_match;
pub use eval::{clear_yq_props_comments, register_yq_props_comment};
pub use eval::{
    output_encoder_saw_truthy, reset_output_encoder_truthy, set_yq_header_preprocess,
    set_yq_node_match_rule, set_yq_slice_reads_node_tags, yq_owned_no_match, yq_result_no_match,
};
pub use eval::{
    set_yq_encoder_prefs, set_yq_load_decoder, set_yq_text_decoder, YqEncoderPrefs, YqTextDecoder,
};
// #8125: whether a container used as an object key is `""`.
pub use eval::set_yq_container_keys;
// #10222: whether integer arithmetic refuses an integer past `i64`.
pub use eval::set_yq_big_int_refusal;
// #3046: the CLI facts `input_filename`/`get_search_list`/`get_jq_origin`/
// `get_prog_origin` read.
pub use eval::cli_context;
pub use expr::{
    ArithOp, ArithSettleMemo, AssignOp, BoundBody, Builtin, CompareOp, Expr, FormatType,
    FuncDefBound, FuncDefData, Import, Include, Libm1, Libm2, Libm3, Literal, LoadKind, LuaOptions,
    MergeFlags, MetaObject, MetaSlot, MetaValue, ModuleMeta, NumberKey, ObjectEntry, ObjectKey,
    Param, Pattern, PatternEntry, PipeStages, Program, SharedArg, SliceBoundKey, StringPart,
    TextCodec, TomlCommentSource, XmlOptions, YqAsWithOuter, YqOuterDoc, YqOutputEncoder,
};
pub use lazy::JqValue;
// #5497: jq's parse-depth limit, applied by the CLI's document routes.
#[doc(hidden)]
pub use parse_message::{
    is_jq_depth_fault, jq_depth_fault_offset, jq_input_depth_fault, jq_refused_escape_offset,
    jq_stream_fault, jq_stream_fault_chunk, jq_stream_fault_end, jq_stream_fault_offset,
    jq_stream_prefix_fault, InputSource, JqOpenTail, JqStreamFaults, TailRead, INVALID_CHARACTER,
    JQ_MAX_PARSING_DEPTH,
};
// #8330: the same limit, applied once per index by the library's jq-mode document entries.
pub(crate) use parse_message::document_depth_fault;
pub use parser::{
    collect_break_sites, collect_call_sites, collect_def_sites, collect_var_sites,
    is_yq_key_context_var, is_yq_map_over_the_list, parse, parse_program,
    parse_program_spelling_yq_tilde_keys, parse_program_with_extra_shadowable_defs,
    parse_program_with_extra_shadowable_defs_all, parse_program_with_mode,
    parse_program_with_mode_and_extensions, parse_with_mode, parse_with_mode_and_extensions,
    parse_yq_metadata_by_select, parse_yq_own_key_writes, set_yq_string_interpolation,
    yq_as_whole_program, yq_binds_by_reference, BreakSite, CallSite, DefSite, ParseError,
    ParserMode, VarSite,
};
pub use resolve::{
    call_arity, resolve_all, resolve_all_jq, resolve_func_calls, resolve_func_calls_all,
    resolve_func_calls_yq, ModuleDef, ModuleRun, ResolveError, RunMarker, UnboundVar,
    UnresolvedCall, UnresolvedLabel,
};
pub use stream::{StreamError, StreamStats, StreamableValue};
/// ADR-0036's timestamp mark (#9315): internal and unstable, `pub` only for the
/// `succinctly` binary crate, so hidden from the docs.
#[doc(hidden)]
pub use value::TimeMark;
pub use value::{
    assert_value_tree_depth, field_map, format_i64_bytes, format_jq_bare_float_bytes,
    format_number_jq_compat, format_u64_bytes, jq_bare_float_display, jq_float_is_scientific,
    nesting_depth_exceeded_message, write_jq_bare_float, ArrayIntoIter, ArrayOf, ArrayVec,
    ArrayVecMut, FieldMap, FlaggedOccurrences, NumberRepr, ObjectMap, ObjectMapEntry,
    ObjectMapIntoIter, ObjectMapOf, OccupiedMapEntry, Occurrences, OwnedValue, ReindexedDoc,
    ScalarKind, SharableLiteral, SharableString, Teardown, VacantMapEntry, JQ_MAX_PRINT_DEPTH,
    MAX_VALUE_TREE_DEPTH, SKIPPED_TOO_DEEP, STACK_FLOOR_NESTING_MESSAGE,
};
/// ADR-0034's key notes (#6547): internal and unstable, `pub` only for the
/// `succinctly` binary crate, so hidden from the docs.
#[doc(hidden)]
pub use value::{CollectionKey, JsonMergeView, KeyNote, KeyNotes};
/// ADR-0030's container source handle (#7243): internal and unstable, `pub`
/// only for the `succinctly` binary crate, so hidden from the docs.
#[doc(hidden)]
pub use value::{EntrySource, NodeSource, SrcRef};
// `pub(crate)`, not `pub`: only `yaml::light`'s alias-chain resolvers (#1191
// code review, #1193/PR #1314) need this from outside `jq::value` --
// re-exporting it as a real public API item would put a crate-internal
// depth-guard helper on docs.rs with no external caller to justify the
// exposure.
pub(crate) use value::assert_depth;
// For the CLI's reader of a document no index can hold (#7425).
#[cfg(feature = "cli")]
pub(crate) use value::index_ceiling_message;
// `pub(crate)` for the same reason (#2206): `json::light`'s number
// writer is the only caller, and the predicate is an implementation
// detail of `format_number_jq_compat`'s fast path -- not something an
// external caller has any use for, and not a contract worth freezing on
// docs.rs.
// `#[doc(hidden)] pub` so the CLI binary (`jq_runner.rs`) can share the same
// fast path without freezing it as a documented library API on docs.rs (#2206).
#[doc(hidden)]
pub use value::is_jq_canonical_number;
pub(crate) use value::jq_canonical_number_prefix;
// `pub(crate)` (#2542): `yaml::light`'s yq-mode float formatters
// (`format_float_with_fraction`, `format_float_yq_yaml`,
// `format_float_yq_with`) share this exact-tie correction with
// `jq_bare_float_display` above -- both jq's and yq's own dtoa references
// were independently confirmed to break the same Rust-formatter tie the
// same way, so this is one shared implementation, not a public API
// surface either mode's callers reach directly.
pub(crate) use value::{correct_shortest_decimal_tiebreak, shortest_decimal_is_wrong_tie};
