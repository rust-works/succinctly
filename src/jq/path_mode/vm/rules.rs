//! The mode's control-flow rules as the call machine's compiler reads them (#7977 step 10).
//!
//! The machine takes its mode as a value, not as a type parameter (#7384's measurement): one copy
//! of the compiler and of the machine serves both modes, and the mode is decided when a program is
//! compiled, so the step loop never asks it. The rules stay defined on [`EvalSemantics`] alone
//! (ADR-0018): a [`Rules`] is built from one implementor's constants by [`Rules::of`], a `const
//! fn`, and the compiler reads the table [`Rules::of_mode`] answers for the program's mode. A rule
//! that changes control flow changes what the compiler emits, or makes it decline the form, never
//! a branch the machine takes per instruction.
//!
//! The value rules (`+` of an array, `==` of numbers, `setpath` of `null`, ...) are not here: the
//! machine reaches them through the per-mode helpers, dispatched by a two-way `match` on the mode
//! at each operator, as `LazySeq` bridges a tag back into a mode ([`EvalTag`]).

use super::super::super::eval::{EvalSemantics, EvalTag, JqSemantics, YqSemantics};

/// The control-flow rules of one mode, copied from its [`EvalSemantics`] constants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct Rules {
    /// [`EvalSemantics::TAG`].
    pub tag: EvalTag,
    /// [`EvalSemantics::BINARY_FANOUT_IS_LEFT_MAJOR`].
    pub binary_fanout_is_left_major: bool,
    /// [`EvalSemantics::EMPTY_OPERAND_BINARY_RULE`].
    pub empty_operand_binary_rule: bool,
    /// [`EvalSemantics::READ_ONLY_ABSENT_KEY_IS_EMPTY`].
    pub read_only_absent_key_is_empty: bool,
    /// [`EvalSemantics::ALTERNATIVE_IS_PER_LEFT_OUTPUT`].
    pub alternative_is_per_left_output: bool,
    /// [`EvalSemantics::SELECT_EMITS_ONCE_IF_ANY_TRUTHY`].
    pub select_emits_once_if_any_truthy: bool,
    /// [`EvalSemantics::ERROR_DISCARDS_THE_OUTPUTS_BEFORE_IT`].
    pub error_discards_the_outputs_before_it: bool,
    /// [`EvalSemantics::ERROR_OF_EMPTY_MESSAGE_ABORTS`].
    pub error_of_empty_message_aborts: bool,
    /// [`EvalSemantics::UNBOUND_VARIABLE_YIELDS_NOTHING`].
    pub unbound_variable_yields_nothing: bool,
    /// [`EvalSemantics::PIPE_EFFECTS_RUN_DEPTH_FIRST`].
    pub pipe_effects_run_depth_first: bool,
    /// [`EvalSemantics::CONSUMERS_DRIVE_PREFETCHED_BODY`].
    pub consumers_drive_prefetched_body: bool,
    /// [`EvalSemantics::ROOT_PATH_CONTEXT_YIELDS_NOTHING`].
    pub root_path_context_yields_nothing: bool,
}

/// jq's rules.
const JQ: Rules = Rules::of::<JqSemantics>();
/// yq's rules.
const YQ: Rules = Rules::of::<YqSemantics>();

impl Rules {
    /// The rules of `S`, read from its constants and nowhere else.
    pub(crate) const fn of<S: EvalSemantics>() -> Self {
        Self {
            tag: S::TAG,
            binary_fanout_is_left_major: S::BINARY_FANOUT_IS_LEFT_MAJOR,
            empty_operand_binary_rule: S::EMPTY_OPERAND_BINARY_RULE,
            read_only_absent_key_is_empty: S::READ_ONLY_ABSENT_KEY_IS_EMPTY,
            alternative_is_per_left_output: S::ALTERNATIVE_IS_PER_LEFT_OUTPUT,
            select_emits_once_if_any_truthy: S::SELECT_EMITS_ONCE_IF_ANY_TRUTHY,
            error_discards_the_outputs_before_it: S::ERROR_DISCARDS_THE_OUTPUTS_BEFORE_IT,
            error_of_empty_message_aborts: S::ERROR_OF_EMPTY_MESSAGE_ABORTS,
            unbound_variable_yields_nothing: S::UNBOUND_VARIABLE_YIELDS_NOTHING,
            pipe_effects_run_depth_first: S::PIPE_EFFECTS_RUN_DEPTH_FIRST,
            consumers_drive_prefetched_body: S::CONSUMERS_DRIVE_PREFETCHED_BODY,
            root_path_context_yields_nothing: S::ROOT_PATH_CONTEXT_YIELDS_NOTHING,
        }
    }

    /// The rules of the mode `tag` names.
    pub(crate) const fn of_mode(tag: EvalTag) -> &'static Self {
        match tag {
            EvalTag::Jq => &JQ,
            EvalTag::Yq => &YQ,
        }
    }

    /// Whether a binary operator whose operands the machine runs itself (an operand that holds a
    /// call) is run as jq runs it: the right operand outermost, an empty operand making the whole
    /// expression empty, and every operand read as it is read anywhere else. yq loops the left
    /// operand outermost, answers an empty operand from a table and reads an arithmetic operand
    /// in a read-only context that reaches through calls (`def f: .zz; {} | f * 2` is empty
    /// there), none of which the machine's operator code has.
    pub(crate) const fn native_operators(&self) -> bool {
        !self.binary_fanout_is_left_major
            && !self.empty_operand_binary_rule
            && !self.read_only_absent_key_is_empty
    }

    /// Whether a pipe, a consumer that can stop early (`first`, `limit`, a `label`) and a body
    /// with an effect run depth-first, each output of a stage handed on before the next is made,
    /// as the machine runs them. yq collects a stage's outputs before the next stage runs, so an
    /// effect, a stop and the order of two errors can differ: the compiler then declines effects
    /// and early-stopping consumers, and takes a pipe only where each stage before the last answers
    /// at most once, so the order of two errors is one in either model.
    pub(crate) const fn depth_first(&self) -> bool {
        self.pipe_effects_run_depth_first && self.consumers_drive_prefetched_body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mode_reads_its_own_constants_7977() {
        assert_eq!(*Rules::of_mode(EvalTag::Jq), Rules::of::<JqSemantics>());
        assert_eq!(*Rules::of_mode(EvalTag::Yq), Rules::of::<YqSemantics>());
        assert_eq!(Rules::of_mode(EvalTag::Jq).tag, EvalTag::Jq);
        assert_eq!(Rules::of_mode(EvalTag::Yq).tag, EvalTag::Yq);
    }

    #[test]
    fn jq_runs_every_form_natively_and_yq_does_not_7977() {
        let jq = Rules::of_mode(EvalTag::Jq);
        assert!(jq.native_operators() && jq.depth_first());
        assert!(!jq.alternative_is_per_left_output && !jq.select_emits_once_if_any_truthy);
        assert!(!jq.error_of_empty_message_aborts && !jq.unbound_variable_yields_nothing);
        let yq = Rules::of_mode(EvalTag::Yq);
        assert!(!yq.native_operators() && !yq.depth_first());
        assert!(yq.alternative_is_per_left_output && yq.select_emits_once_if_any_truthy);
        assert!(yq.error_of_empty_message_aborts && yq.unbound_variable_yields_nothing);
        assert!(yq.error_discards_the_outputs_before_it && yq.root_path_context_yields_nothing);
    }
}
