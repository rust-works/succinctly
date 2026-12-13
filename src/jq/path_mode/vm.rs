//! The call machine (#7977, ADR-0026's route): jq-mode programs that hold a recursive `def`, or a
//! `?//` chain whose keys read the chain's own variables (#8213), compiled to instructions and run
//! on contiguous stacks in the image of jq 1.7.1's `execute.c`.
//!
//! The shipped evaluators run a `def` call by substitution (ADR-0020) on the native stack
//! (ADR-0025), which is exponential or refused on the shapes of #7699, #7787, #7803, #7870,
//! #7893 and #7928. jq instead compiles a program once (`compile.c`) and runs it on explicit
//! stacks, so depth is data and a call costs a frame. This module is that model:
//!
//! - [`compile`] turns the program, and the prelude bodies it reaches, into one flat
//!   instruction vector ([`compile::Insn`]);
//! - a **data stack** holds values;
//! - a **frame stack** holds call frames, each naming its function, the frame it closes over
//!   (its static link, jq's `frame_get_level`) and its return address, with its parameters
//!   and locals in one flat **slot** vector (a closure is code plus a frame index, as jq's
//!   `struct closure`);
//! - a **fork stack** holds choice points (jq's `fork_point`), each saving the heights of the
//!   other three.
//!
//! The data and frame stacks follow gojq's `stack.go` ([`Stack`]): a block records the block
//! below it (`next`), `save` raises the protection watermark (`limit`) to the top, and `push`
//! writes above `max(index, limit)`, so a block a live fork point can still reach is never
//! overwritten. A value popped above the watermark is moved out; one at or below it is copied
//! (jq's `stack_pop`). A frame popped above the watermark frees its slots (`frame_pop`). The
//! same rule guards the slot vector: a slot below the top fork point's saved slot height
//! ([`Vm::watermark`]) belongs to a frame a fork point can resume into, so a last read of a
//! variable ([`compile::Insn::LoadLast`]) moves its value out only above that height.
//!
//! Backtracking pops a fork point, restores the heights it saved and resumes where it says
//! (jq's `stack_restore` and the `ON_BACKTRACK` arms). An error or a `break` is a backtrack
//! carrying the error; `try` is jq's `TRY_BEGIN`/`TRY_END`, and `label` a `try` whose handler
//! stops its own break. The dispatch loop ([`Vm::exec`]) is the only loop, so the native stack
//! stays constant whatever the recursion depth; only a leaf recurses natively, bounded by its
//! own text.
//!
//! A call-free subtree is a leaf, run by `Interp::eval` with `Reg::top()`, reading its free
//! variables from the slots through a borrowed view ([`LeafView`]); its outputs past the first
//! become a fork point that yields them one per backtrack. A leaf holds `.[]` and `range(n)` only
//! where it takes all their outputs itself, under a `[...]` or in a `reduce` (#7977 step 3), so
//! `[range(1e6)]` is built in one pass and `first(.[])` still stops after one element.
//!
//! The machine is on unless a caller turns it off ([`super::set_call_machine`]; on in the CLI
//! since #7977 step 6, and always in jq mode since step 11; the library's default since #8315).
//! Off, [`decide`] is never asked and nothing here runs.
//!
//! A program is compiled once, by [`decide`], and the [`Compiled`] code it answers is what [`run`]
//! runs. The code owns what it holds and nothing in it changes as it runs, so a run whose route is
//! pinned keeps it with the pin and runs it on every document (#7977 step 5).

use super::*;

mod compile;
mod rules;
#[cfg(feature = "std")]
mod ticks;

use super::super::walk::any_pattern_key;
pub(crate) use compile::type_name_bit;
pub(super) use compile::CompileHints;
use compile::{ArgSpec, Callee, ChainStep, Code, Insn, Tail, NO_LEVEL, NO_SLOT};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The byte budget of the control state ([`Vm::bytes`]): the capacity of the data, frame, slot
/// and fork stacks, as this run has grown them ([`grow`]; a stack kept from an earlier document
/// is charged as it is grown into, [`Spare`]). Past it a call, a fork point or a growth refuses with the shipped
/// evaluators' recursion wording ([`refusal`]), and so does a failed allocation of any of them.
/// jq itself has no such bound: it runs until memory runs out, an ADR-0018 rule 4(c) divergence
/// recorded in `docs/compliance/jq/limitations.md`. It bounds the machine's own state, not
/// memory: what the values hold is not counted, nor are `[...]` accumulators and buffered leaf
/// outputs, which hold values the program builds (they grow fallibly, so a failed allocation is
/// a refusal too). What a run holds in all is bounded by the memory limit ([`Limits::memory`],
/// #8064) where a caller installed a probe, and what a path-tracking program's collectors hold, and
/// the paths the run's walks output that it still holds, by [`Limits::collected`] (#8241, #8269,
/// #8382).
const BUDGET: usize = 1 << 30;

/// The entries of a collected array that [`Limits::collected`] does not charge (#8241): a path of
/// a real document is shorter, so `[paths]` and `[path(..)]` are charged nothing. It is the size
/// the shipped `recurse` charges one more node for (`RECURSE_SIZE_PER_NODE`).
const FREE_ENTRIES: usize = 64;

/// The entries past [`FREE_ENTRIES`] that the arrays a run's collectors hold may come to in all,
/// in code that tracks paths (#8241): `RECURSE_MAX_ITEMS` nodes of `RECURSE_SIZE_PER_NODE` units,
/// the most the shipped `recurse` delivers, about 2.2 GB of path keys. A path walk with no end
/// (`[path(recurse(.a))]`) outputs paths a key longer each time, so its collector holds O(n²) keys
/// after n outputs while the control state grows by O(n): the byte budget never reaches it, and the
/// memory limit only at half the machine's memory, which such a walk fills at gigabytes a second.
const COLLECTED_ENTRIES: usize = 1 << 26;

/// The samples a run keeps of its path walks' outputs per [`Limits::collected`] keys they output,
/// past the 64th of each path ([`Vm::charge_walk`], #8269, #8382): it keeps up to twice as many,
/// and halves them, doubling the keys between two, when it has.
const WALK_SAMPLES: usize = 32;

/// A frame's `rounds` in a `repeat` loop a consumer can stop (`limit`, `first`), which the
/// shipped evaluators do not bound ([`Vm::repeat_is_eager`]): its rounds are not counted, and
/// `emitted` holds [`QUIET`] and its rounds in a row that output nothing.
const UNCOUNTED: u32 = u32::MAX;

/// The `emitted` of an uncounted `repeat`: above every output bound, so each of its outputs
/// takes [`Vm::charge_output`]'s path, which marks the round [`HEARD`].
const QUIET: u32 = 1 << 31;

/// An uncounted `repeat`'s round that has output something.
const HEARD: u32 = 1 << 30;

/// A [`Counts::owner`] for a loop entered by a tail call: the frame's own, and its outputs
/// counted although it is not yet a round.
const COUNTED: i32 = -2;

/// The segments a tail loop may run (#8060): the rounds that cross a stage on their way to the
/// call ([`compile::Insn::Call`]'s `crossing`). Such a round starts the loop's round count again,
/// where the shipped tail loop nests and its nested call starts a loop of its own, and is charged
/// a segment instead.
///
/// It is the round cap. The shipped route nests at most [`MAX_EVAL_FRAMES`] (40,000) deep, so any
/// cap from there up refuses no loop the shipped route answers by nesting. But a crossing is also
/// counted where the shipped route goes on in the same loop (a stage it settles that the machine
/// runs as a leaf or a collector, `[. + 1] | .[0] | f`), and there that route refuses only past
/// `MAX_LOOP_ROUNDS` rounds: a lower cap would refuse such a loop of 100,000 rounds, which it, jq
/// and the machine before #8060 answer. So a loop that crosses a stage at every round is refused
/// at the same round as before, and one that crosses less often runs a full count between two
/// crossings.
const MAX_LOOP_SEGMENTS: usize = MAX_LOOP_ROUNDS;

// A frame counts its loop's rounds and outputs in `u32`s, below `UNCOUNTED` and `HEARD`.
const _: () = assert!(MAX_LOOP_ROUNDS < u32::MAX as usize - BOUND_ROUND_WEIGHT);
const _: () = assert!(MAX_LOOP_SEGMENTS < u32::MAX as usize - BOUND_ROUND_WEIGHT);
const _: () = assert!(MAX_EVAL_FRAMES as usize <= MAX_LOOP_SEGMENTS);
const _: () = assert!(MAX_LOOP_OUTPUTS < HEARD as usize);
const _: () = assert!(MAX_REPEAT_ROUNDS < MAX_LOOP_ROUNDS);
const _: () = assert!(REPEAT_WIDTH_BUDGET < MAX_LOOP_OUTPUTS);

/// The bounds one run keeps: [`SHIPPED`] for every run, smaller ones in the unit tests.
#[derive(Clone, Copy)]
struct Limits {
    /// The byte budget ([`BUDGET`]).
    bytes: usize,
    /// The rounds a tail loop may run: the shipped `MAX_LOOP_ROUNDS` (#5379, #5292).
    rounds: u32,
    /// The segments a tail loop may run, each of up to `rounds` rounds ([`MAX_LOOP_SEGMENTS`],
    /// #8060).
    segments: u32,
    /// The outputs a zero-argument `def`'s tail loop may emit once it has run
    /// `OUTPUT_BUDGET_AFTER_ROUNDS` rounds: the shipped `MAX_LOOP_OUTPUTS` (#5379).
    outputs: u32,
    /// The numbers one `range` may produce: the shipped `MAX_RANGE_TOTAL` (#5292).
    range: usize,
    /// The entries past [`FREE_ENTRIES`] a run's collectors may hold in code that tracks paths
    /// ([`COLLECTED_ENTRIES`], or [`super::set_call_machine_collected_entries`]'s, #8241), and the
    /// keys past the 64th of each path that the paths the run's walks have output and the program
    /// still holds may come to ([`Vm::charge_walk`], #8269, #8382).
    collected: usize,
    /// The process's memory and its limit, when a caller installed a probe
    /// ([`super::set_call_machine_memory`], #8064). With one, the run is refused once the
    /// process holds more than the limit, and no loop is refused for its outputs; without one,
    /// the output bound above stands, so a run is never unbounded.
    memory: Option<MemoryProbe>,
    /// What makes the probe when the run first needs a sample, while it is not made yet
    /// ([`super::set_call_machine_memory_lazily`], [`make_probe`]): until it is, the run has no
    /// probe, so the output bound stands ([`Vm::resolve_probe`]).
    lazy: Option<fn() -> Option<MemoryProbe>>,
}

/// The bounds of every run, the shipped evaluators' own.
const SHIPPED: Limits = Limits {
    bytes: BUDGET,
    rounds: MAX_LOOP_ROUNDS as u32,
    segments: MAX_LOOP_SEGMENTS as u32,
    outputs: MAX_LOOP_OUTPUTS as u32,
    range: MAX_RANGE_TOTAL,
    collected: COLLECTED_ENTRIES,
    memory: None,
    lazy: None,
};

/// How a run reads the memory the process holds, and the most it may (#8064).
///
/// The library reads no figure of the process itself: the CLI installs one, sampling its resident
/// memory (`/proc/self/statm` on Linux, the physical footprint plus the pages marked reusable on
/// macOS) against a limit it computes once per process from the memory available to it.
#[derive(Clone, Copy)]
pub(super) struct MemoryProbe {
    /// The bytes the process holds now, `None` when they cannot be read.
    pub(super) sample: fn() -> Option<usize>,
    /// The most it may hold before a run is refused.
    pub(super) limit: usize,
}

/// The probe of the process, once made: installed as it is ([`set_memory_probe`]), or made by
/// the source installed for it ([`set_memory_probe_source`]) when a run first needs a sample, and
/// `None` if the source could make none.
#[cfg(feature = "std")]
static PROBE: std::sync::OnceLock<Option<MemoryProbe>> = std::sync::OnceLock::new();

/// What makes the probe of the process, for a run to call when it first needs a sample: the
/// process then reads no figure of itself, and opens no file for it, unless a run of the machine
/// lasts long enough to sample (#8064, the box timing of PR #8083).
#[cfg(feature = "std")]
static PROBE_SOURCE: std::sync::OnceLock<ProbeSource> = std::sync::OnceLock::new();

/// What makes a probe: its sample and its limit, or `None` where the process's memory cannot be
/// read.
#[cfg(feature = "std")]
pub(super) type ProbeSource = fn() -> Option<super::CallMachineProbe>;

/// Install `probe` for every later run of the process (the first one installed stays).
#[cfg(feature = "std")]
pub(super) fn set_memory_probe(probe: MemoryProbe) {
    let _ = PROBE.set(Some(probe));
}

/// Install `source` to make the process's probe when a run first needs a sample (the first one
/// installed stays; a probe installed as it is takes precedence).
#[cfg(feature = "std")]
pub(super) fn set_memory_probe_source(source: ProbeSource) {
    let _ = PROBE_SOURCE.set(source);
}

/// The probe of the process, if made.
fn memory_probe() -> Option<MemoryProbe> {
    #[cfg(feature = "std")]
    {
        PROBE.get().copied().flatten()
    }
    #[cfg(not(feature = "std"))]
    {
        None
    }
}

/// Whether a caller installed a probe or a source for one ([`set_memory_probe`],
/// [`set_memory_probe_source`]), made or not.
fn probe_installed() -> bool {
    #[cfg(feature = "std")]
    {
        PROBE.get().is_some() || PROBE_SOURCE.get().is_some()
    }
    #[cfg(not(feature = "std"))]
    {
        false
    }
}

/// Whether a source was installed and the probe is not made yet ([`Limits::lazy`]).
fn probe_pending() -> bool {
    #[cfg(feature = "std")]
    {
        PROBE.get().is_none() && PROBE_SOURCE.get().is_some()
    }
    #[cfg(not(feature = "std"))]
    {
        false
    }
}

/// Make the process's probe, once for the process, from the installed source.
fn make_probe() -> Option<MemoryProbe> {
    #[cfg(feature = "std")]
    {
        *PROBE.get_or_init(|| {
            PROBE_SOURCE
                .get()
                .and_then(|source| source())
                .map(|(sample, limit)| MemoryProbe { sample, limit })
        })
    }
    #[cfg(not(feature = "std"))]
    {
        None
    }
}

/// What a run builds, by [`estimate`], before a pending probe is made whatever the clock says
/// ([`Vm::tick`]): a program that builds this much is no short one.
const PENDING_BUILT: usize = 1 << 20;

/// Check points between two reads of the clock away from a leaf (#8064). The clock is also read
/// at the end of every leaf ([`Vm::check_clock`]), whose one evaluation can run for as long as
/// its program does; between two leaves the machine's own instructions do a bounded amount of
/// work each, so 256 of them pass quickly, and a value a check point sees built counts as one
/// more for every 4 KiB its size is estimated at ([`estimate`]), so a run that builds large
/// values reaches the clock sooner. A read at every check point cost a tail loop 1.8% more
/// instructions at 16.
const CLOCK_EVERY: u32 = 256;

/// The longest a run goes between two samples of the process's memory while the clock is read:
/// a millisecond, so a run's growth between two samples is what it can allocate in one, whatever
/// it did before (a flat phase, a fall, another document).
#[cfg(feature = "std")]
const SAMPLE_PERIOD: std::time::Duration = std::time::Duration::from_millis(1);

/// Leaves after which one asks `Instant` whatever the CPU's counter says ([`Vm::check_clock`]):
/// a counter that stalls, or runs far slower than assumed, cannot leave a run of leaves unsampled.
#[cfg(feature = "std")]
const LEAF_BACKSTOP: u8 = 64;

/// Growths a run lets through on one sample of the process's memory before it reads another,
/// whatever the CPU's counter says ([`Vm::growth_fits`], #8282): a counter that stalls cannot leave
/// a run of growths unsampled.
#[cfg(feature = "std")]
const GROWTH_BACKSTOP: u16 = 1024;

/// Consecutive failed reads of the probe after which a run gives it up: the probe is dropped for
/// the rest of that run and the later documents of the same compiled program ([`Spare`]), and
/// the shipped output bound applies there again; a nested run or another program asks the probe
/// afresh.
const PROBE_FAILURES: u8 = 3;

/// When a run next samples the process's memory (#8064). Kept between the documents of a run
/// ([`Spare`]), as the process's memory is one figure across them.
///
/// Every check point (a call, an append, a store, a leaf, an operator that builds a container or
/// a string) counts down to a read of the clock, and a value one sees built counts as more the
/// larger it is ([`estimate`], O(1): a string's length, a container's entries times their slot);
/// the end of every leaf also reads the clock ([`Vm::check_clock`]). At the clock the memory is
/// sampled when a millisecond has passed since the last sample, or when the bytes estimated
/// built since then pass half the room the last sample left: a burst after a flat phase, growth
/// that compounds, or a run of leaves building what the estimate does not see, is sampled
/// within a millisecond or as soon as the values it builds could have spent half the room,
/// whichever comes first.
#[derive(Clone, Copy)]
struct Sampler {
    /// Check points, weighted, left before the clock is read.
    left: u32,
    /// The bytes estimated built since the last sample.
    built: usize,
    /// The bytes the last sample read, 0 before the first.
    last: usize,
    /// When the last sample was read.
    #[cfg(feature = "std")]
    at: Option<std::time::Instant>,
    /// The CPU's counter when a leaf last asked the clock ([`Vm::check_clock`]).
    #[cfg(feature = "std")]
    ticked: u64,
    /// The counter's ticks in about a millisecond ([`ticks::per_millisecond`]), read by the first
    /// leaf of a run with a probe ([`Vm::leaf_clock`]); `u64::MAX` until then.
    #[cfg(feature = "std")]
    per_ms: u64,
    /// Leaves left before one asks `Instant` whatever the counter says ([`LEAF_BACKSTOP`]).
    #[cfg(feature = "std")]
    leaves: u8,
    /// The CPU's counter when the last sample was read ([`Vm::reading`]), which a growth that
    /// fits the room it left goes by for a millisecond ([`Vm::growth_fits`], #8282).
    #[cfg(feature = "std")]
    read: u64,
    /// Growths let through on the last sample since it was read, up to [`GROWTH_BACKSTOP`].
    #[cfg(feature = "std")]
    skipped: u16,
    /// How many times a leaf asked the clock ([`Vm::leaf_clock`]), for the test of the backstop.
    #[cfg(all(test, feature = "std"))]
    leaf_clocks: u32,
    /// Failed reads of the probe in a row.
    failures: u8,
}

impl Default for Sampler {
    fn default() -> Self {
        Self {
            left: CLOCK_EVERY,
            built: 0,
            last: 0,
            #[cfg(feature = "std")]
            at: None,
            #[cfg(feature = "std")]
            ticked: 0,
            #[cfg(feature = "std")]
            per_ms: u64::MAX,
            #[cfg(feature = "std")]
            leaves: 1,
            #[cfg(feature = "std")]
            read: 0,
            #[cfg(feature = "std")]
            skipped: 0,
            #[cfg(all(test, feature = "std"))]
            leaf_clocks: 0,
            failures: 0,
        }
    }
}

/// What a leaf's own loops count their check points against (#8381): a leaf is one evaluation on
/// `Interp::eval`, and a collector, a `reduce` or a `foreach` inside it (`[range(1e9) |
/// [range(100)]]` in a program the machine takes) runs to its end there, where no check point of
/// the machine's and no read of its clock at a leaf's end ([`Vm::check_clock`]) sees what it
/// builds, so before the meter such a run grew past the memory limit until the system stopped
/// it.
///
/// [`Vm::exec`] puts one on its `Interp` for the run when the run has a probe or its source, and
/// takes it off at the end: elsewhere (the library's `Interp` route, a run without a probe) the
/// interpreter has none, and its deadline ([`meter_due`]) is never reached. With one, the check
/// points are every 8th step of a `reduce` or `foreach` and every growth of a collector or of a
/// leaf's buffer of outputs once it holds 8 values or more. Each compares the CPU's counter with
/// the deadline, a millisecond past the last sample, and once it has passed the process's memory
/// is sampled ([`meter_tick`]); a fold's every 512th step reads the meter whatever the counter
/// says, and every [`LEAF_BACKSTOP`] reads `Instant` is asked too, so a counter that stalls cannot
/// leave a leaf unsampled. A growth that adds 1 MiB of slots or more samples first, whatever the
/// clock says ([`meter_growth_sample`]). Past the limit the leaf raises the memory bound's
/// refusal, which nothing in the leaf catches (`Raise::Fatal`).
#[derive(Clone, Copy)]
pub(super) struct LeafMeter {
    /// The run's probe, once made.
    probe: Option<MemoryProbe>,
    /// What makes it, while it is not made ([`Limits::lazy`]).
    lazy: Option<fn() -> Option<MemoryProbe>>,
    /// The CPU's counter at the last sample, or when the run's machine was made ([`Vm::made`]),
    /// so a run shorter than about a millisecond samples nothing and makes no probe, as the
    /// machine's own first read of the clock does ([`Vm::since_made`]).
    #[cfg(feature = "std")]
    sampled: u64,
    /// The counter's ticks in about a millisecond, read at the first expiry; `u64::MAX` until then.
    #[cfg(feature = "std")]
    per_ms: u64,
    /// Reads of the counter left before `Instant` is asked whatever the counter says, so a
    /// counter that stalls cannot leave a leaf unsampled ([`LEAF_BACKSTOP`]).
    #[cfg(feature = "std")]
    reads: u8,
    /// When `Instant` last started the clock or sampled, for that backstop.
    #[cfg(feature = "std")]
    at: Option<std::time::Instant>,
}

impl LeafMeter {
    /// The meter of a run within `limits` whose machine was made at the counter's `made`, or
    /// `None` when the run has no probe and no source.
    fn of(limits: &Limits, #[cfg(feature = "std")] made: u64) -> Option<Self> {
        if limits.memory.is_none() && limits.lazy.is_none() {
            return None;
        }
        Some(Self {
            probe: limits.memory,
            lazy: limits.lazy,
            #[cfg(feature = "std")]
            sampled: made,
            #[cfg(feature = "std")]
            per_ms: u64::MAX,
            #[cfg(feature = "std")]
            reads: LEAF_BACKSTOP,
            #[cfg(feature = "std")]
            at: None,
        })
    }
}

/// The CPU counter's ticks in about a millisecond for the leaf meter ([`ticks::per_millisecond`]),
/// or the tests' own ([`METER_PER_MS`]).
#[cfg(feature = "std")]
fn meter_per_ms() -> u64 {
    #[cfg(test)]
    if let Some(per_ms) = METER_PER_MS.with(Cell::get) {
        return per_ms;
    }
    ticks::per_millisecond()
}

#[cfg(all(test, feature = "std"))]
std::thread_local! {
    /// The leaf meter's millisecond in the CPU's ticks for the tests, in place of the counter's
    /// own: `0` makes every check point due and every read sample, so a test counts the check
    /// points a run reaches; a far one makes none due, so only a forced sample samples.
    pub(super) static METER_PER_MS: Cell<Option<u64>> = const { Cell::new(None) };
}

#[cfg(test)]
std::thread_local! {
    /// How many times a leaf's meter ran out ([`meter_tick`]) with a meter on, how many of those
    /// sampled the process, and how many refused the run, for the tests.
    pub(super) static METER_TICKS: Cell<(u32, u32, u32)> = const { Cell::new((0, 0, 0)) };
}

/// A leaf's check point found the meter's deadline passed ([`meter_due`]): with a meter on read
/// the CPU's counter and sample the process's memory if it is due, refusing the run past the
/// limit ([`LeafMeter`]). Without one the deadline is set as far off as it goes, so the
/// interpreter outside a run of the machine does nothing more.
#[cold]
#[inline(never)]
pub(super) fn meter_tick(it: &Interp<'_>) -> Result<(), Raise> {
    meter_read(it, 0, false)
}

/// A leaf's collector is about to grow by `extra` bytes of slots, 1 MiB or more
/// ([`Interp::meter_growth`]): with a meter on, sample the process now, whatever the clock says,
/// and refuse the run if its memory and the growth pass the limit, as the machine refuses an
/// accumulator's growth, so a doubling never takes a run from below the limit to twice it.
#[cold]
#[inline(never)]
pub(super) fn meter_growth_sample(it: &Interp<'_>, extra: usize) -> Result<(), Raise> {
    meter_read(it, extra, true)
}

/// Keep `meter` for the run, and the deadline a fold's step compares the CPU's counter with
/// ([`meter_due`]): a millisecond past its last sample, once the counter's rate is known.
#[inline(always)]
fn store_meter(it: &Interp<'_>, meter: LeafMeter) {
    #[cfg(feature = "std")]
    it.meter_due.set(meter.sampled.saturating_add(meter.per_ms));
    it.meter.set(Some(meter));
}

/// Whether a fold's step is due to read the leaf meter's clock (#8381): the CPU's counter has
/// passed the deadline the last read left ([`store_meter`]). An instruction and a compare, so a
/// fold can ask every 8th step; never with no meter on.
#[inline(always)]
pub(super) fn meter_due(it: &Interp<'_>) -> bool {
    #[cfg(feature = "std")]
    {
        ticks::now() >= it.meter_due.get()
    }
    // No clock without `std`: a fold's every 8th step reads the meter, which samples.
    #[cfg(not(feature = "std"))]
    {
        it.meter_due.get() != u64::MAX
    }
}

/// [`meter_tick`] and [`meter_growth_sample`]: `force` samples without asking the clock, and
/// `extra` bytes are added to the sample before it is compared with the limit.
fn meter_read(it: &Interp<'_>, extra: usize, force: bool) -> Result<(), Raise> {
    // Without `std` there is no clock to bypass: every read samples.
    #[cfg(not(feature = "std"))]
    let _ = force;
    let Some(mut meter) = it.meter.get() else {
        it.meter_due.set(u64::MAX);
        return Ok(());
    };
    #[cfg(test)]
    METER_TICKS.with(|n| {
        let (ticks, samples, refusals) = n.get();
        n.set((ticks + 1, samples, refusals));
    });
    #[cfg(feature = "std")]
    {
        if meter.per_ms == u64::MAX {
            meter.per_ms = meter_per_ms();
        }
        let now = ticks::now();
        meter.reads = meter.reads.saturating_sub(1);
        let counted = force || now.wrapping_sub(meter.sampled) >= meter.per_ms;
        if !counted && meter.reads > 0 {
            store_meter(it, meter);
            return Ok(());
        }
        meter.reads = LEAF_BACKSTOP;
        let clock = std::time::Instant::now();
        if !counted {
            // The backstop: `Instant` decides, and its first read only starts its clock.
            match meter.at {
                Some(at) if clock.duration_since(at) >= SAMPLE_PERIOD => {}
                Some(_) => {
                    store_meter(it, meter);
                    return Ok(());
                }
                None => {
                    meter.at = Some(clock);
                    store_meter(it, meter);
                    return Ok(());
                }
            }
        }
        meter.sampled = now;
        meter.at = Some(clock);
    }
    if meter.probe.is_none() {
        if let Some(make) = meter.lazy.take() {
            meter.probe = make();
        }
    }
    store_meter(it, meter);
    let Some(probe) = meter.probe else {
        // A source that makes none: the run has no probe, and the leaf counts no further. The
        // meter stays, with neither, so the machine does not ask the source again
        // ([`Vm::resolve_probe`]).
        it.meter_due.set(u64::MAX);
        return Ok(());
    };
    #[cfg(test)]
    METER_TICKS.with(|n| {
        let (ticks, samples, refusals) = n.get();
        n.set((ticks, samples + 1, refusals));
    });
    match (probe.sample)() {
        Some(now) if now.saturating_add(extra) > probe.limit => {
            #[cfg(test)]
            METER_TICKS.with(|n| {
                let (ticks, samples, refusals) = n.get();
                n.set((ticks, samples, refusals + 1));
            });
            Err(memory_refusal())
        }
        _ => Ok(()),
    }
}

/// An O(1) estimate of the heap `v` holds, for [`Sampler`]: a string's bytes, a container's
/// entries at a slot each, and the same of its first and last entries one level down (with an
/// object's first and last keys), where a value built from an earlier one most often keeps what
/// it added (`$a + [[range(n)]]`, `[$x, .]`, `. + {k: v}`). Never a walk: the entries' own
/// entries are theirs, counted when they were built, or shared; what it does not see (a middle
/// entry, anything two levels down) is the clock's to catch ([`Vm::check_clock`]).
#[inline(always)]
fn estimate(v: &OwnedValue) -> usize {
    match v {
        OwnedValue::Array(items) => {
            let ends = match (items.first(), items.last()) {
                (Some(first), Some(last)) if items.len() > 1 => {
                    shallow(first).saturating_add(shallow(last))
                }
                (Some(only), _) => shallow(only),
                _ => 0,
            };
            shallow(v).saturating_add(ends)
        }
        OwnedValue::Object(map) => {
            let entries = map.iter_stored().as_slice();
            let first = entries
                .first()
                .map_or(0, |(key, value)| key.len().saturating_add(shallow(value)));
            let last = match entries {
                [_, .., (key, value)] => key.len().saturating_add(shallow(value)),
                _ => 0,
            };
            let ends = first.saturating_add(last);
            shallow(v).saturating_add(ends)
        }
        _ => shallow(v),
    }
}

/// The heap `v` holds at its own level: a string's bytes, or a container's entries at a slot each.
#[inline(always)]
fn shallow(v: &OwnedValue) -> usize {
    match v {
        OwnedValue::String(s) => s.len(),
        OwnedValue::Array(items) => items.len() * core::mem::size_of::<OwnedValue>(),
        OwnedValue::Object(map) => map.len() * 2 * core::mem::size_of::<OwnedValue>(),
        _ => 0,
    }
}

/// No return address: the main program's frame, whose `RET` is an output.
const NO_RET: u32 = u32::MAX;

/// One block of a [`Stack`]: a value and the index of the block below it (`-1`: none). An index
/// fits in an `i32`, as the budget bounds the stacks well below that.
struct Block<T> {
    value: T,
    next: i32,
}

// A frame block is step 1's (#7977), 36 bytes of frame and a 4-byte link, and the loop's segment
// count (#8060): 40 bytes of frame.
const _: () = assert!(core::mem::size_of::<FrameRec>() == 40);
// A node is held in `OwnedValue`'s spare tags, so a run over a document charges its data and
// slot blocks what a run over an owned input does (#7977 step 9).
const _: () = assert!(core::mem::size_of::<DocVal>() == core::mem::size_of::<OwnedValue>());
const _: () = assert!(core::mem::size_of::<Block<FrameRec>>() == 44);

/// gojq's `stack` (`stack.go`): a forest of blocks in one `Vec`, with a protection watermark.
///
/// `index` is the top block of the live stack and `limit` the highest block a live fork point
/// can still reach. Every block at or below `limit` is protected: it is never overwritten and
/// its value is never moved out, so a fork point that restores `(index, limit)` finds the stack
/// it saved. That one rule is what keeps backtracking sound; everything that moves a value out
/// asks [`Stack::top_free`] first. The one exception is [`Stack::pop_n`] (jq's `DUPN`), whose
/// protecting fork point resumes by popping the block unread.
struct Stack<T> {
    data: Vec<Block<T>>,
    index: isize,
    limit: isize,
    /// The capacity the budget charges ([`Vm::bytes`]): what this run has grown the stack to,
    /// never more than `data`'s own capacity, which may be larger when the vector is kept from
    /// an earlier document ([`Spare`]).
    cap: usize,
}

impl<T> Stack<T> {
    #[cfg(test)]
    fn new() -> Self {
        Self::over(Vec::new())
    }

    /// An empty stack over `data`, an empty vector kept from an earlier run, none of whose
    /// capacity is charged yet.
    fn over(data: Vec<Block<T>>) -> Self {
        debug_assert!(data.is_empty());
        Self {
            data,
            index: -1,
            limit: -1,
            cap: 0,
        }
    }

    /// `stack_push`: write above both the top and the watermark, so no protected block is
    /// overwritten.
    #[inline(always)]
    fn push(&mut self, value: T) {
        let at = self.index.max(self.limit) + 1;
        let block = Block {
            value,
            next: self.index as i32,
        };
        let u = at as usize;
        if u == self.data.len() {
            self.data.push(block);
        } else {
            self.push_overwrite(u, block);
        }
        self.index = at;
    }

    #[cold]
    #[inline(never)]
    fn push_overwrite(&mut self, u: usize, block: Block<T>) {
        debug_assert!(u < self.data.len());
        self.data[u] = block;
    }

    /// Whether [`Stack::push`] has room within the charged capacity, so without growing.
    #[inline(always)]
    fn has_room(&self) -> bool {
        ((self.index.max(self.limit) + 1) as usize) < self.cap
    }

    /// Whether the top block is above the watermark: no fork point reaches it.
    #[inline(always)]
    fn top_free(&self) -> bool {
        self.index > self.limit
    }

    /// `stack_save`: protect every block up to the top, and return what [`Stack::restore`]
    /// resets to.
    #[inline(always)]
    fn save(&mut self) -> (isize, isize) {
        let saved = (self.index, self.limit);
        if self.index > self.limit {
            self.limit = self.index;
        }
        saved
    }

    /// `stack_restore`: back to a fork point's saved `(index, limit)`.
    #[inline]
    fn restore(&mut self, (index, limit): (isize, isize)) {
        self.index = index;
        self.limit = limit;
        // Every block above both is unreachable now.
        self.data.truncate((index.max(limit) + 1) as usize);
    }
}

impl<V: MValue> Stack<V> {
    /// The top value, read where it is.
    #[inline(always)]
    fn top(&self) -> &V {
        &self.data[self.index as usize].value
    }

    /// jq's `stack_pop`: moved out above the watermark, copied at or below it.
    #[inline(always)]
    fn pop(&mut self) -> V {
        let i = self.index as usize;
        let free = self.top_free();
        self.index = self.data[i].next as isize;
        if free {
            // The top block is most often the last: taken off whole, with nothing left to drop.
            if i + 1 == self.data.len() {
                if let Some(block) = self.data.pop() {
                    return block.value;
                }
            }
            self.pop_truncate(i)
        } else {
            self.data[i].value.clone_fast()
        }
    }

    #[cold]
    #[inline(never)]
    fn pop_truncate(&mut self, i: usize) -> V {
        let value = core::mem::replace(&mut self.data[i].value, V::null());
        self.data.truncate(i);
        value
    }

    /// Pop and discard the top value: above the watermark it is popped and dropped without
    /// calling out-of-line drop glue for copy-only scalars; at or below it the index simply steps
    /// down without cloning the protected value.
    #[inline(always)]
    fn drop_top(&mut self) {
        let i = self.index as usize;
        let free = self.top_free();
        self.index = self.data[i].next as isize;
        if free {
            if i + 1 == self.data.len() {
                if let Some(block) = self.data.pop() {
                    block.value.drop_fast();
                    return;
                }
            }
            self.drop_top_truncate(i);
        }
    }

    #[cold]
    #[inline(never)]
    fn drop_top_truncate(&mut self, i: usize) {
        self.data.truncate(i);
    }

    /// jq's `stack_popn`: moved out either way, `null` left in a protected block.
    #[inline]
    fn pop_n(&mut self) -> V {
        let i = self.index as usize;
        let free = self.top_free();
        self.index = self.data[i].next as isize;
        let value = core::mem::replace(&mut self.data[i].value, V::null());
        if free {
            self.data.truncate(i);
        }
        value
    }
}

/// A call frame (jq's `struct frame`), its parameters and locals held in [`Vm::slots`].
#[derive(Clone, Copy)]
struct FrameRec {
    /// The function it runs, an index into [`Code::funcs`].
    func: u32,
    /// The counts of the loop it is in.
    counts: Counts,
    /// Where its `RET` resumes ([`NO_RET`]: the main program's, whose `RET` is an output).
    ret: u32,
    /// The frame its `RET` returns into, when it is not the one below it (`-1`): a callee that
    /// closes over its caller's frame, called in tail position (`Tail::Keep`), returns past
    /// the caller, whose frame it needed only while it ran.
    exit: i32,
    /// The frame this one closes over (its static link), or -1. A frame index fits in an `i32`
    /// and a slot index in a `u32`, as the budget bounds both stacks well below that.
    env: i32,
    /// Where its slots start.
    base: u32,
}

/// A frame's loop counts ([`Vm::loop_counts`]). A tail call hands them on; a protected frame's
/// counts are written in place, as they are the loop's, whichever path through it runs.
#[derive(Clone, Copy)]
struct Counts {
    /// The rounds of the loop: the tail calls to its definitions since the ordinary call that
    /// started it, or since the last one that crossed a stage, charged against
    /// [`Limits::rounds`] ([`UNCOUNTED`] in a `repeat` a consumer can stop).
    rounds: u32,
    /// The loop's tail calls that crossed a stage (#8060), each of which started `rounds` again,
    /// charged against [`Limits::segments`].
    segments: u32,
    /// The outputs (`RET`s) the loop has made so far, charged against [`Limits::outputs`]
    /// ([`QUIET`] in an uncounted `repeat`).
    emitted: u32,
    /// The frame whose loop this frame's outputs are charged to, when it is not this one's own:
    /// a helper or a closure the loop's round tail-called, while a fork point keeps the loop's
    /// frame (`-1`: its own, counted once it is a round; [`COUNTED`]: its own, counted from the
    /// call that entered the loop).
    owner: i32,
    /// The definition the loop started at, which a refusal is named for, as the shipped tail
    /// loop names it (the low [`ENTRY_BITS`]), and the loop's rounds unweighted, saturating at
    /// `OUTPUT_BUDGET_AFTER_ROUNDS` (the bits above): the shipped output bound starts after that
    /// many tail rounds, however much each one costs.
    entry: u32,
}

/// The bits of [`Counts::entry`] that name the definition; the compiler declines a program of
/// more functions.
pub(super) const ENTRY_BITS: u32 = 25;

const ENTRY_MASK: u32 = (1 << ENTRY_BITS) - 1;

// The unweighted round count fits above the function index.
const _: () = assert!(OUTPUT_BUDGET_AFTER_ROUNDS < (1 << (32 - ENTRY_BITS)));

impl Counts {
    /// The counts of a loop that starts at `func`.
    const fn fresh(func: u32) -> Self {
        Self {
            rounds: 0,
            segments: 0,
            emitted: 0,
            owner: -1,
            entry: func,
        }
    }

    /// The definition the loop started at.
    fn entry(self) -> u32 {
        self.entry & ENTRY_MASK
    }

    /// The loop's tail rounds, unweighted, up to `OUTPUT_BUDGET_AFTER_ROUNDS`.
    fn taken(self) -> u32 {
        self.entry >> ENTRY_BITS
    }

    /// The counts of the loop's next round, its weighted rounds now `rounds`.
    #[inline(always)]
    fn next_round(self, rounds: u32) -> Self {
        let taken = self.taken();
        let taken = if taken < OUTPUT_BUDGET_AFTER_ROUNDS as u32 {
            taken + 1
        } else {
            taken
        };
        Self {
            rounds,
            entry: self.entry() | (taken << ENTRY_BITS),
            ..self
        }
    }

    /// The counts of the loop's next round when that round crossed a stage (#8060): its segments
    /// now `segments`, and its round count started again, as the shipped tail loop's nested call
    /// starts a loop of its own, whose entering call is not one of its rounds.
    #[inline(always)]
    fn next_segment(self, segments: u32) -> Self {
        Self {
            segments,
            ..self.next_round(0)
        }
    }
}

/// A closure: code over a frame (jq's `struct closure`).
#[derive(Clone, Copy)]
struct Closure {
    func: u32,
    frame: isize,
}

/// Bounded ring buffer of the last `n` values kept by `map(f) | .[-n]` ([`Slot::Ring`], #8571).
struct Ring<V> {
    buf: Vec<V>,
    head: usize,
}

/// A frame's slot: a variable's value, a closure parameter, a `[...]` accumulator, a bounded ring
/// buffer for `map(f) | .[-n]`, or the path register a `path(f)` keeps while `f` runs
/// ([`compile::Insn::PathBegin`]).
enum Slot<V = OwnedValue> {
    Val(V),
    Clo(Closure),
    Acc(Vec<OwnedValue>),
    Ring(Box<Ring<V>>),
    Reg(Box<Reg>),
}

/// What a run's path walks have been charged together ([`Vm::charge_walk`], #8269, #8357, #8382):
/// every `path(f)` (`PATH_END`) and every walking `paths` leaf ([`PathWalk`]) adds its paths past
/// 64 keys here, so a walk with no end made of many `path(f)` or `paths` calls is charged as one.
/// Kept on [`Vm`], never in [`Spare`], so a fresh or restarted run starts at zero, a program that
/// runs no walk past 64 keys allocates nothing, and at most `2 * WALK_SAMPLES` (64) handles live
/// on [`Vm`] and drop with it.
#[derive(Default)]
struct WalkCharge {
    /// The keys past [`FREE_ENTRIES`] of each path the walk has output.
    keys: usize,
    /// The `keys` past which the next sample is taken.
    next: usize,
    /// The keys between two samples; 0 until the walk outputs a path longer than 64 keys.
    step: usize,
    /// Samples of the walk's paths past 64 keys, one every `step` keys, each with how many steps it
    /// stands for: the path itself while something but the sample holds it, `None` once nothing
    /// else does (it was dropped then, and nothing can hold it again).
    samples: Vec<(Option<OwnedValue>, usize)>,
}

/// What [`WalkCharge::charge`] did with a path.
enum Charged {
    /// Nothing more to do: no sample was due.
    Quiet,
    /// It took a sample of the path, its elements' address and length.
    Sampled((usize, usize)),
    /// The walk holds more than the bound.
    Refused,
    /// A sample found no memory.
    NoRoom,
}

impl WalkCharge {
    /// Charge `path`, of `keys` keys past the 64th, against `bound` ([`Vm::charge_walk`]).
    fn charge(&mut self, bound: usize, keys: usize, path: &OwnedValue) -> Charged {
        if self.step == 0 {
            self.step = (bound / WALK_SAMPLES).max(1);
        }
        let before = self.keys;
        self.keys = self.keys.saturating_add(keys);
        let crossed = before <= bound && self.keys > bound;
        if self.keys <= self.next && !crossed {
            return Charged::Quiet;
        }
        // The steps this path stands for, at least one.
        let steps = (self.keys.saturating_sub(self.next) / self.step).max(1);
        self.next = self.keys.saturating_add(self.step);
        let (mut held, mut total, mut kept, mut heaviest) = (0usize, 0usize, 0usize, 0usize);
        for (sample, weight) in &mut self.samples {
            if let Some(OwnedValue::Array(items)) = sample {
                if items.handles() > 1 {
                    held = held.saturating_add(*weight);
                    kept += 1;
                    heaviest = heaviest.max(*weight);
                } else {
                    *sample = None;
                }
            }
            total = total.saturating_add(*weight);
        }
        if self.samples.len() >= 2 * WALK_SAMPLES {
            // Every other sample, with as many keys between two.
            let mut i = 0;
            self.samples.retain(|_| {
                i += 1;
                i % 2 == 0
            });
            self.step = self.step.saturating_mul(2);
        }
        if self.samples.try_reserve(1).is_err() {
            return Charged::NoRoom;
        }
        self.samples.push((Some(path.clone()), steps));
        let charged = self.keys;
        // `held / total` of the walk's keys, the heaviest held sample counted in neither, so that one
        // held path (the last, kept by a fold) is never a share of the keys.
        let (held, total) = (held - heaviest, total - heaviest);
        if charged > bound
            && kept >= 2
            && (held as u128) * (charged as u128) > (bound as u128) * (total as u128)
        {
            return Charged::Refused;
        }
        match path {
            OwnedValue::Array(items) => Charged::Sampled((items.as_ptr() as usize, items.len())),
            // patchcov: coverage tolerate-line reason="unreachable: a walk's output is a path, an array"
            _ => Charged::Quiet,
        }
    }
}

/// A value the machine holds (#7977 step 9): an [`OwnedValue`] on a run over an owned input, or a
/// [`DocVal`] on a run over a document read through its index, where a value can be a node of the
/// document that nothing has materialized.
///
/// The machine is generic over it, so a run over an owned input is the code it was before step 9,
/// with every arm for a node compiled out ([`MValue::DOC`]), and a run over a document is one
/// more copy of the machine whatever the document's format: the format is behind the
/// [`DocNodes`] the run reads nodes through.
trait MValue: Clone {
    /// Whether a value can be a node ([`DocVal`]).
    const DOC: bool;
    /// `null`, what a slot or a block a value was moved out of holds.
    fn null() -> Self;
    fn owned(v: OwnedValue) -> Self;
    /// The value if it is owned, `None` for a node.
    fn as_owned(&self) -> Option<&OwnedValue>;
    /// Mutable reference to the owned value, `None` for a node.
    fn as_owned_mut(&mut self) -> Option<&mut OwnedValue>;
    /// The node's id, `None` for an owned value. Asked only under [`MValue::DOC`], so a run over
    /// an owned input compiles no branch for a node: a `Result` of the two, whose `Ok` shares
    /// `OwnedValue`'s tag (a niche), left the check in that run's code (#7977 step 9).
    fn node(&self) -> Option<usize>;
    /// The value, known to be owned; `null` for a node, which no caller hands it.
    fn owned_value(self) -> OwnedValue;
    /// A leaf's view of the slots ([`LeafView`]).
    fn view<'v>(slots: &'v [Slot<Self>], doc: Option<&'v dyn DocNodes>) -> Slots<'v>;
    /// Owned values as values, in place where they are the same type.
    fn owned_vec(values: Vec<OwnedValue>) -> Vec<Self>;
    /// What [`DocNodes::eval`] answered, as values: only a run over a document asks.
    fn from_docs(values: Vec<DocVal>) -> Vec<Self>;
    /// A node as a value: only a run over a document asks.
    fn of_node(node: usize) -> Self;
    /// What [`DocNodes::single`] answered, as a value: only a run over a document asks.
    fn from_doc(value: DocVal) -> Self;
    /// Inline clone fast path for copy-only scalars (`Null`/`Bool`/`Int`/`Float`/`Node`),
    /// deferring heap-backed variants to an out-of-line helper so hot stack/slot ops avoid
    /// calling `OwnedValue::clone` on plain numbers and booleans (#8349).
    fn clone_fast(&self) -> Self;
    /// Like [`MValue::clone_fast`], promoting an unshared string longer than 32 bytes to
    /// refcounted storage before cloning when `promote` is set (programs that never query
    /// `jv_identical`), so repeated reads of a constructed string stay O(1).
    fn clone_share(&mut self, promote: bool) -> Self;
    /// Drop `self`, eliding the out-of-line `drop_in_place` call for copy-only scalars
    /// (`Null`/`Bool`/`Int`/`Float`/`Node`).
    fn drop_fast(self);
    /// Wrap a navigated value with its parent and step key (#8611 Decision D2-b).
    /// Only called under `V::DOC && self.code.extensions`.
    fn step(value: OwnedValue, parent: Self, key: OwnedValue) -> Self;
    /// Borrow `self` as a [`DocVal`]; `None` on [`OwnedValue`].
    fn as_doc(&self) -> Option<&DocVal>;
}

#[inline(never)]
fn clone_pos_slow(p: &Rc<PosVal>) -> DocVal {
    DocVal::Pos(Rc::clone(p))
}

#[inline(never)]
fn drop_pos_slow(p: Rc<PosVal>) {
    drop(p);
}

/// The path component recorded for an index step on `container` by `key` (#8611 Decision D2-b):
/// in-bounds array indices (including negative and float indices) resolve to their non-negative
/// integer position, matching document-node array indexing.
fn resolved_step_key(container: &OwnedValue, key: &OwnedValue) -> OwnedValue {
    if let OwnedValue::Array(items) = container {
        if let Some(idx) = array_index(items.len(), key) {
            return OwnedValue::Int(idx as i64);
        }
    }
    key.clone()
}

/// `alias` text for a non-document value (`DocVal::Owned` or `DocVal::Pos`), matching
/// `eval_generic::eval_builtin_in` for `Builtin::Alias`.
fn owned_alias_text(v: &OwnedValue) -> String {
    match v {
        OwnedValue::String(s) => s.to_string(),
        OwnedValue::Int(_) | OwnedValue::Float(_) | OwnedValue::NumberLiteral(..) => {
            owned_to_string::<JqSemantics>(v)
        }
        OwnedValue::Bool(b) => String::from(if *b { "true" } else { "false" }),
        OwnedValue::Null => String::from("null"),
        OwnedValue::SpelledScalar(_, text) => text.to_string(),
        OwnedValue::Array(_) | OwnedValue::Object(_) => String::new(),
    }
}

#[inline(never)]
fn clone_owned_slow(v: &OwnedValue) -> OwnedValue {
    v.clone()
}

#[inline(never)]
fn clone_owned_share_slow(v: &mut OwnedValue, promote: bool) -> OwnedValue {
    if promote {
        if let OwnedValue::String(s) = v {
            if !s.is_shared() && s.len() > 32 {
                s.promote();
            }
        }
    }
    v.clone()
}

#[inline(never)]
fn drop_owned_slow(v: OwnedValue) {
    drop(v);
}

#[inline(always)]
fn drop_slot_fast<V: MValue>(slot: Slot<V>) {
    match slot {
        Slot::Val(v) => v.drop_fast(),
        Slot::Clo(_) => {}
        other => drop_slot_slow(other),
    }
}

#[inline(never)]
fn drop_slot_slow<V: MValue>(slot: Slot<V>) {
    drop(slot);
}

#[inline(always)]
fn set_slot_val<V: MValue>(slot: &mut Slot<V>, val: V) {
    let old = core::mem::replace(slot, Slot::Val(val));
    drop_slot_fast(old);
}

#[inline(always)]
fn truncate_slots_fast<V: MValue>(slots: &mut Vec<Slot<V>>, to: usize) {
    let len = slots.len();
    if len == to {
        return;
    }
    if len == to + 1 {
        if let Some(slot) = slots.pop() {
            drop_slot_fast(slot);
            return;
        }
    }
    truncate_slots_slow(slots, to);
}

#[inline(never)]
fn truncate_slots_slow<V: MValue>(slots: &mut Vec<Slot<V>>, to: usize) {
    while slots.len() > to {
        if let Some(slot) = slots.pop() {
            drop_slot_fast(slot);
        }
    }
}

/// Extract an exact-`f64`-range integer (`|n| <= 2^53`, excluding `-0` literals) for jq-mode
/// inline `+`/`-`/`*` fast paths (#8349). Values outside `[-2^53, 2^53]` or `-0` literals fall
/// back to `combine_in` so jq's always-`f64` rounding and `-0.0` preservation match 1.7.1.
#[inline(always)]
fn jq_exact_int(v: &OwnedValue) -> Option<i64> {
    match v {
        OwnedValue::Int(n) if n.unsigned_abs() <= (1u64 << 53) => Some(*n),
        OwnedValue::NumberLiteral(NumberRepr::Int(n), text)
            if n.unsigned_abs() <= (1u64 << 53) && (*n != 0 || !text.starts_with('-')) =>
        {
            Some(*n)
        }
        _ => None,
    }
}

/// Extract an exact-`f64`-range integer (`|n| <= 2^53`) for jq-mode inline comparisons (#8349).
#[inline(always)]
fn jq_cmp_int(v: &OwnedValue) -> Option<i64> {
    match v {
        OwnedValue::Int(n) | OwnedValue::NumberLiteral(NumberRepr::Int(n), _)
            if n.unsigned_abs() <= (1u64 << 53) =>
        {
            Some(*n)
        }
        _ => None,
    }
}

/// Inline jq-mode `(Int, Int)` fast path for `+`, `-`, `*` when both operands and the result
/// stay within `f64`'s exact-integer range `[-2^53, 2^53]`. Returns `None` on overflow,
/// out-of-range operands, `-0` literals, `0 * negative` / `negative * 0` (which must yield
/// `-0.0` per jq 1.7.1), or non-integer operands so `combine_in` handles them.
#[inline(always)]
fn fast_jq_bin(op: ArithOp, l: &OwnedValue, r: &OwnedValue) -> Option<i64> {
    let a = jq_exact_int(l)?;
    let b = jq_exact_int(r)?;
    let res = match op {
        // |a|, |b| <= 2^53 so a + b and a - b cannot overflow i64.
        ArithOp::Add => a + b,
        ArithOp::Sub => a - b,
        // `0 * -1` and `-1 * 0` produce `-0.0` in jq 1.7.1 (#3440).
        ArithOp::Mul(_) if (a == 0 || b == 0) && (a < 0) != (b < 0) => return None,
        ArithOp::Mul(_) => a.checked_mul(b)?,
        _ => return None,
    };
    (res.unsigned_abs() <= (1u64 << 53)).then_some(res)
}

/// Inline jq-mode `(Int, Int)` fast path for `==`, `!=`, `<`, `<=`, `>`, `>=` when both operands
/// are integers within `[-2^53, 2^53]`.
#[inline(always)]
fn fast_jq_cmp(op: CompareOp, l: &OwnedValue, r: &OwnedValue) -> Option<bool> {
    let a = jq_cmp_int(l)?;
    let b = jq_cmp_int(r)?;
    Some(match op {
        CompareOp::Eq => a == b,
        CompareOp::Ne => a != b,
        CompareOp::Lt => a < b,
        CompareOp::Le => a <= b,
        CompareOp::Gt => a > b,
        CompareOp::Ge => a >= b,
    })
}

impl MValue for OwnedValue {
    const DOC: bool = false;
    #[inline(always)]
    fn null() -> Self {
        Self::Null
    }
    #[inline(always)]
    fn owned(v: OwnedValue) -> Self {
        v
    }
    #[inline(always)]
    fn as_owned(&self) -> Option<&OwnedValue> {
        Some(self)
    }
    #[inline(always)]
    fn as_owned_mut(&mut self) -> Option<&mut OwnedValue> {
        Some(self)
    }
    #[inline(always)]
    fn node(&self) -> Option<usize> {
        None
    }
    #[inline(always)]
    fn owned_value(self) -> OwnedValue {
        self
    }
    #[inline(always)]
    fn view<'v>(slots: &'v [Slot<Self>], _: Option<&'v dyn DocNodes>) -> Slots<'v> {
        Slots::Owned(slots)
    }
    #[inline(always)]
    fn owned_vec(values: Vec<OwnedValue>) -> Vec<Self> {
        values
    }
    // patchcov: coverage tolerate reason="unreachable: a run over an owned input holds no node, so nothing asks the document"
    fn from_docs(values: Vec<DocVal>) -> Vec<Self> {
        values
            .into_iter()
            .map(|v| match v {
                DocVal::Owned(v) => v,
                DocVal::Pos(p) => p.value.clone(),
                DocVal::Node(_) => Self::Null,
            })
            .collect()
    }
    fn of_node(_: usize) -> Self {
        Self::Null
    }
    fn from_doc(value: DocVal) -> Self {
        match value {
            DocVal::Owned(v) => v,
            DocVal::Pos(p) => p.value.clone(),
            DocVal::Node(_) => Self::Null,
        }
    }
    // patchcov: coverage end
    #[inline(always)]
    fn clone_fast(&self) -> Self {
        match self {
            Self::Null => Self::Null,
            Self::Bool(b) => Self::Bool(*b),
            Self::Int(n) => Self::Int(*n),
            Self::Float(f) => Self::Float(*f),
            other => clone_owned_slow(other),
        }
    }
    #[inline(always)]
    fn clone_share(&mut self, promote: bool) -> Self {
        match self {
            Self::Null => Self::Null,
            Self::Bool(b) => Self::Bool(*b),
            Self::Int(n) => Self::Int(*n),
            Self::Float(f) => Self::Float(*f),
            other => clone_owned_share_slow(other, promote),
        }
    }
    #[inline(always)]
    fn drop_fast(self) {
        match self {
            Self::Null | Self::Bool(_) | Self::Int(_) | Self::Float(_) => {}
            other => drop_owned_slow(other),
        }
    }
    #[inline(always)]
    fn step(value: OwnedValue, _parent: Self, _key: OwnedValue) -> Self {
        value
    }
    #[inline(always)]
    fn as_doc(&self) -> Option<&DocVal> {
        None
    }
}

impl MValue for DocVal {
    const DOC: bool = true;
    #[inline(always)]
    fn null() -> Self {
        Self::Owned(OwnedValue::Null)
    }
    #[inline(always)]
    fn owned(v: OwnedValue) -> Self {
        Self::Owned(v)
    }
    #[inline(always)]
    fn as_owned(&self) -> Option<&OwnedValue> {
        match self {
            Self::Owned(v) => Some(v),
            Self::Pos(p) => Some(&p.value),
            Self::Node(_) => None,
        }
    }
    #[inline(always)]
    fn as_owned_mut(&mut self) -> Option<&mut OwnedValue> {
        match self {
            Self::Owned(v) => Some(v),
            Self::Node(_) | Self::Pos(_) => None,
        }
    }
    #[inline(always)]
    fn node(&self) -> Option<usize> {
        match self {
            Self::Node(n) => Some(*n),
            Self::Owned(_) | Self::Pos(_) => None,
        }
    }
    #[inline(always)]
    fn owned_value(self) -> OwnedValue {
        match self {
            Self::Owned(v) => v,
            Self::Pos(p) => match Rc::try_unwrap(p) {
                Ok(mut inner) => core::mem::replace(&mut inner.value, OwnedValue::Null),
                Err(rc) => rc.value.clone(),
            },
            // patchcov: coverage tolerate-line reason="unreachable: every caller asks node() first"
            Self::Node(_) => OwnedValue::Null,
        }
    }
    fn view<'v>(slots: &'v [Slot<Self>], doc: Option<&'v dyn DocNodes>) -> Slots<'v> {
        Slots::Doc(slots, doc)
    }
    fn owned_vec(values: Vec<OwnedValue>) -> Vec<Self> {
        values.into_iter().map(DocVal::Owned).collect()
    }
    #[inline(always)]
    fn from_docs(values: Vec<DocVal>) -> Vec<Self> {
        values
    }
    #[inline(always)]
    fn of_node(node: usize) -> Self {
        Self::Node(node)
    }
    #[inline(always)]
    fn from_doc(value: DocVal) -> Self {
        value
    }
    #[inline(always)]
    fn clone_fast(&self) -> Self {
        match self {
            Self::Node(n) => Self::Node(*n),
            Self::Owned(v) => Self::Owned(v.clone_fast()),
            Self::Pos(p) => clone_pos_slow(p),
        }
    }
    #[inline(always)]
    fn clone_share(&mut self, promote: bool) -> Self {
        match self {
            Self::Node(n) => Self::Node(*n),
            Self::Owned(v) => Self::Owned(v.clone_share(promote)),
            Self::Pos(p) => clone_pos_slow(p),
        }
    }
    #[inline(always)]
    fn drop_fast(self) {
        match self {
            Self::Node(_) => {}
            Self::Owned(v) => v.drop_fast(),
            Self::Pos(p) => drop_pos_slow(p),
        }
    }
    #[inline(never)]
    fn step(value: OwnedValue, parent: Self, key: OwnedValue) -> Self {
        Self::Pos(Rc::new(PosVal { value, parent, key }))
    }
    #[inline(always)]
    fn as_doc(&self) -> Option<&DocVal> {
        Some(self)
    }
}

/// The slots a [`LeafView`] reads, of either kind of run.
enum Slots<'v> {
    Owned(&'v [Slot<OwnedValue>]),
    Doc(&'v [Slot<DocVal>], Option<&'v dyn DocNodes>),
}

/// What a `try` fork point does with an error that reaches it.
enum Handler {
    /// `try` without `catch`, and `?`: an error ends the body with no output.
    None,
    Code(usize),
    /// A label's: stops this label's break, re-raises anything else. `stops` marks a label of
    /// the prelude's (`first`, `limit`, `nth`), the consumers that can stop a `repeat`.
    Label {
        id: u64,
        stops: bool,
    },
}

/// What a fork point resumes when backtracked into.
enum Kind<V = OwnedValue> {
    /// `FORK`: resume at the address, unless an error is raised.
    Branch(usize),
    /// `TRY_BEGIN`, and a label's.
    Try(Handler),
    /// `TRY_END`: an error raised past it is wrapped, so its own `try` does not catch it.
    TryEnd,
    /// `EACH`: the container's next element (and `parent` when an extension program tracks the
    /// iterated value's position, #8611).
    Each {
        container: OwnedValue,
        parent: Option<V>,
        next: usize,
        resume: usize,
    },
    /// `EACH` over an array node of the document, one element at a time (#8251's review): the
    /// element it handed out last (`elem`, at `index`), the next found when resumed. Once the run
    /// has materialized the document ([`DocNodes::whole`]) it goes on as [`Kind::Each`] over the
    /// array's value from the next index, so its order and its outputs do not change.
    EachNode {
        array: usize,
        elem: usize,
        index: usize,
        resume: usize,
    },
    /// `EACH` over an object node of the document (#8288): the nodes of the values it has not
    /// handed out yet, checked whole before the first was, each counted as read as it is handed
    /// out.
    EachMembers {
        members: alloc::vec::IntoIter<usize>,
        resume: usize,
    },
    /// `RANGE`: the next number, and how many it has produced.
    Range {
        cur: f64,
        max: f64,
        made: usize,
        resume: usize,
    },
    /// `inputs` (#7977 step 7): the next document of the input queue, read when resumed, and
    /// the address to resume at with it.
    Inputs(usize),
    /// A leaf's outputs past its first, then the error it ended with, if any; on a run over a
    /// document, also the elements of a node `EACH` iterates (#7977 step 9).
    Values {
        vals: alloc::vec::IntoIter<V>,
        end: Option<Raise>,
        resume: usize,
    },
    /// [`Kind::Values`] of a leaf run while the register tracked a path (#7977 step 8): each
    /// output with the register it left.
    TrackedValues {
        vals: alloc::vec::IntoIter<(OwnedValue, Reg)>,
        end: Option<Raise>,
        resume: usize,
    },
    /// `paths` over a value (#8357): the next path of the walk, found when resumed.
    Paths { walk: Box<PathWalk>, resume: usize },
    /// `paths` / `leaf_paths` over a document node (#8363): the next path of the walk through the
    /// document's index, found when resumed.
    DocPaths {
        walk: Box<DocPathWalk>,
        resume: usize,
    },
    /// Static linear path chain walk (#8358): the next path of [`compile::Insn::ChainWalk`],
    /// found lazily against the source slot without pinning any container.
    Chain { walk: Box<ChainWalk>, resume: usize },
    /// `..` over a value (#7946's review): the next node of the walk, found when resumed.
    Descend { walk: Box<Descent>, resume: usize },
    /// `DESTRUCTURE_ALT`: an error that reaches it, wrapped or not, resumes the next
    /// alternative at the address, the error dropped; a backtrack with no error passes it.
    Alt(usize),
    /// `STOREVN`'s: a backtrack that passes it, error or not, sets the slot at this index of
    /// [`Vm::slots`] back to `null`.
    Unbind(usize),
}

/// A fork point (jq's `struct forkpoint`): what to resume, and the heights to restore. The
/// register it saved, which jq keeps in the fork point too (`path_len`, `value_at_path`,
/// `subexp_nest`), is [`Vm::regs`]'s entry at the same height, kept only for code that tracks
/// paths ([`Code::tracks`]), so a fork point of any other program is no larger.
struct Fork<V = OwnedValue> {
    kind: Kind<V>,
    data: (isize, isize),
    frames: (isize, isize),
    slots: usize,
}

/// Where [`Vm::step`] goes next.
enum Flow {
    /// Run the instruction at this address.
    Next(usize),
    /// Backtrack: resume the top fork point.
    Back,
    /// The consumer wants no more outputs.
    Stop,
}

/// The machine's state for one run of one program on one document.
struct Vm<'c, 'e, V: MValue = OwnedValue> {
    it: &'c Interp<'e>,
    code: &'e Code,
    /// The document a run over one reads its nodes through (#7977 step 9); `None` on a run over
    /// an owned input.
    doc: Option<&'c dyn DocNodes>,
    data: Stack<V>,
    frames: Stack<FrameRec>,
    slots: Vec<Slot<V>>,
    forks: Vec<Fork<V>>,
    /// The charged capacities of `slots` and `forks` (as [`Stack::cap`]).
    slots_cap: usize,
    forks_cap: usize,
    /// jq's path register (`path`, `value_at_path`, `subexp_nest`, #7977 step 8): `Reg::top()`
    /// throughout a run of code that does not track paths.
    reg: Reg,
    /// The register each fork point saved, one per entry of `forks`, when the code tracks paths
    /// ([`Code::tracks`]); empty otherwise. Its charged capacity is `regs_cap`.
    regs: Vec<Reg>,
    regs_cap: usize,
    /// A call's arguments on their way into the callee's slots, kept between calls.
    scratch: Vec<Slot<V>>,
    limits: Limits,
    /// When the run next samples the process's memory ([`Limits::memory`]).
    sampler: Sampler,
    /// Whether a growth was refused for want of memory ([`Vm::growth_fits`]): the refusal is then
    /// the memory bound's, not the budget's.
    memory_over: bool,
    /// The entries past [`FREE_ENTRIES`] of the arrays the run's collectors hold, charged against
    /// [`Limits::collected`] in code that tracks paths ([`Vm::charge_collected`], #8241): the sum
    /// of `charges`, and 0 exactly when it is empty.
    collected: usize,
    /// Each open collector that has been charged: its slot ([`Vm::slots`]' index) and what it holds
    /// of `collected`. Collectors open and close in last-in, first-out order (an outer one appends
    /// only once every one opened inside it has handed its array on or been left), so this is a
    /// stack whose top is the innermost: a collector's charge leaves with it, when `LOAD_ACC`
    /// hands its array on or when an error, a `?` or a `break` backtracks past the fork point that
    /// would resume its `LOAD_ACC` ([`Vm::drop_charge`]), each in O(1).
    charges: Vec<(usize, usize)>,
    /// Whether the run has handed an output to its consumer: a run over a document that has not
    /// is run again over the materialized document once it materializes it ([`Vm::switched`]).
    emitted: bool,
    /// Set when the run stopped to be run again over the materialized document
    /// ([`Vm::switched`], [`run_over`]), or, in code whose nodes stay nodes
    /// ([`compile::Code::keeps_nodes`], yq mode), to give the document back to the shipped route
    /// ([`Vm::node_owned`]).
    restart: Cell<bool>,
    /// Whether the run copied a node of its document into a value that can reach an output
    /// ([`Vm::node_owned`] other than to read the node, [`super::note_copied`], #8332): handed to
    /// the thread when the run ends ([`run_over`]).
    copied: Cell<bool>,
    /// The elements' address and the length of the array charged last, so that one array a fork
    /// point keeps on the data stack and a collector takes again and again is charged once.
    last_charged: (usize, usize),
    /// The elements' address and the length of the path [`Vm::charge_walk`] sampled last, which
    /// a collector that takes it next is charged for although the sample shares it.
    last_sample: (usize, usize),
    /// What this run's path walks (`path(f)` and walking `paths` leaves) have been charged
    /// together ([`Vm::charge_walk`], #8269, #8357, #8382). Not kept in [`Spare`], so every run
    /// (and every restarted run) starts fresh and drops its samples when it ends.
    walk: WalkCharge,
    /// The entries of [`Vm::charges`] the charge bookkeeping examined, for the test that pins it
    /// at O(1) per operation (#8241): any search it does must count what it reads here.
    #[cfg(test)]
    charge_reads: u64,
    /// Whether [`Vm::charge_walk`] refused the run, for the tests that tell its refusal from the
    /// memory limit's, which has the same wording (#8269).
    #[cfg(test)]
    walk_refused: bool,
    /// The CPU's counter when this machine was made ([`ticks::now`]), so that the run's first
    /// read of the clock can tell a first leaf that ran a period from a short run.
    #[cfg(feature = "std")]
    made: u64,
    /// The instructions run, for the tests that pin how work scales.
    #[cfg(test)]
    steps: u64,
    /// Whether dead fork points are dropped ([`Vm::drop_dead_forks`]); off only for the
    /// differential test that dropping them changes no answer.
    #[cfg(test)]
    drops: bool,
    /// Whether a growth may go by the last sample ([`Vm::fits_last_sample`]); off only for the
    /// differential test that doing so changes no answer.
    #[cfg(test)]
    skips: bool,
}

/// Whether `v` is a number, of whichever representation.
fn is_number(v: &OwnedValue) -> bool {
    matches!(
        v,
        OwnedValue::Int(_) | OwnedValue::Float(_) | OwnedValue::NumberLiteral(..)
    )
}

/// Make room for one more element in `v` by doubling its charged capacity `cap`, or say it
/// cannot: when the bytes the control state holds while it grows (`used` now, plus the new
/// block, the old one still held until it is copied) pass `budget`, or the allocation fails.
/// Answers the bytes the charge grew by.
///
/// The charge is what a fresh vector would have grown to, so a run's bounds do not depend on
/// what an earlier document left in a kept vector ([`Spare`]): one kept with room allocates
/// nothing until the charge passes its capacity.
#[cold]
#[inline(never)]
fn grow<T>(v: &mut Vec<T>, cap: &mut usize, used: usize, budget: usize) -> Result<usize, ()> {
    let want = cap.saturating_mul(2).max(4);
    let size = core::mem::size_of::<T>();
    if used.saturating_add(want.saturating_mul(size)) > budget {
        return Err(());
    }
    if v.capacity() < want {
        move_to_capacity(v, want)?;
    }
    let grew = (want - *cap) * size;
    *cap = want;
    Ok(grew)
}

/// The bytes `v`'s allocation holds.
fn bytes_of<T>(v: &Vec<T>) -> usize {
    v.capacity().saturating_mul(core::mem::size_of::<T>())
}

/// Make room for one more value in an accumulator, fallibly: values the program builds are not
/// the budget's, but a failed allocation is still a refusal, not an abort.
#[cold]
#[inline(never)]
fn reserve<T>(items: &mut Vec<T>) -> Result<(), ()> {
    let want = items.capacity().saturating_mul(2).max(4);
    move_to_capacity(items, want)
}

/// The hardware page size on Apple platforms: 16 KiB on Apple Silicon (ARM64) and 4 KiB on
/// Intel (x86_64).
#[cfg(any(target_vendor = "apple", test))]
const APPLE_PAGE_SIZE: usize = if cfg!(target_arch = "aarch64") {
    16 * 1024
} else {
    4 * 1024
};

/// Read one byte from each `page_size`-byte page overlapped by `slice` with volatile loads of
/// `MaybeUninit<u8>`.
///
/// On macOS, a large moving `realloc` remaps the old pages into the new mapping lazily via
/// `vm_copy`, dropping them from `TASK_VM_INFO`'s `phys_footprint` (and `resident_size`) until
/// faulted in the new mapping (#8064, #8567). Reading one byte per page faults the existing
/// physical pages back into the new mapping's page tables immediately — restoring accurate
/// footprint accounting without allocating a second physical copy of the buffer.
///
/// Uses `MaybeUninit<u8>` so touching padding or inactive enum bytes inside `T` is sound.
#[cfg(any(target_vendor = "apple", test))]
#[allow(unsafe_code)]
// volatile byte reads strictly within `slice`'s live allocation
// `MaybeUninit<u8>` is a 1-byte `#[repr(transparent)]` union; using it instead of `u8` keeps
// touching padding or inactive enum bytes inside `T` sound.
#[allow(clippy::volatile_composites)]
fn touch_pages<T>(slice: &[T], page_size: usize) -> usize {
    debug_assert!(page_size > 0);
    let bytes = core::mem::size_of_val(slice);
    if bytes < page_size {
        return 0;
    }
    let base = slice.as_ptr().cast::<core::mem::MaybeUninit<u8>>();
    let mut touched = 0usize;
    let mut off = 0usize;
    while off < bytes {
        // SAFETY: `off < bytes == size_of_val(slice)`, so `base.add(off)` lies within `slice`'s
        // live allocation; reading `MaybeUninit<u8>` imposes no validity invariant.
        let _ = unsafe { core::ptr::read_volatile(base.add(off)) };
        touched += 1;
        off = off.saturating_add(page_size);
    }
    // Also touch the last byte so an unaligned allocation straddling a page boundary cannot leave
    // its final partial page untouched.
    if (bytes - 1) % page_size != 0 {
        // SAFETY: `bytes >= page_size >= 1`, so `bytes - 1 < bytes` is in bounds.
        let _ = unsafe { core::ptr::read_volatile(base.add(bytes - 1)) };
        touched += 1;
    }
    touched
}

/// Give `v` room for `want` elements, fallibly.
///
/// Grows by `realloc` (`Vec::try_reserve_exact`) on every platform so the old and new blocks are
/// not held physically live at once (#8567). On macOS, when a large `realloc` moves the buffer to
/// a new address, the allocator remaps the old pages lazily (`vm_copy`) and the kernel's physical
/// footprint stops counting them until they are faulted there, which let a runaway collector pass
/// its memory limit by up to a fifth on unwind (#8064). Touching one byte per page of the moved
/// prefix when the pointer changes faults the existing physical pages back into the footprint
/// immediately with zero extra physical memory. On Linux a large `realloc` moves the pages
/// (`mremap`) and the resident set keeps counting them.
fn move_to_capacity<T>(v: &mut Vec<T>, want: usize) -> Result<(), ()> {
    #[cfg(target_vendor = "apple")]
    let old_ptr = v.as_ptr();
    v.try_reserve_exact(want.saturating_sub(v.len()))
        .map_err(|_| ())?;
    #[cfg(target_vendor = "apple")]
    if v.as_ptr() != old_ptr {
        let _ = touch_pages(v.as_slice(), APPLE_PAGE_SIZE);
    }
    Ok(())
}

/// `INDEX`'s `path_intact` failure: `Invalid path expression near attempt to access element ..`.
#[cold]
#[inline(never)]
fn index_not_intact(key: &OwnedValue, container: &OwnedValue) -> Raise {
    raise_msg(EvalError::invalid_path_expression_near_access(
        key, container,
    ))
}

/// The refusal past [`BUDGET`] or [`Limits::rounds`]: succinctly's own recursion-limit wording
/// (ADR-0025), naming the definition (`f/1 exceeded maximum recursion depth`).
fn refusal(name: &str, arity: usize) -> Raise {
    Raise::Fatal(named_depth_refusal(
        name.strip_prefix("_sp_").unwrap_or(name),
        arity,
    ))
}

/// The refusal of a run whose process holds more than its memory limit (#8064): its own wording,
/// as nothing need recurse to reach it, and naming no definition, since which one is running when
/// a sample reads past the limit depends on where the sample lands.
fn memory_refusal() -> Raise {
    Raise::Fatal(EvalError::resource_limit(String::from(
        "memory limit exceeded",
    )))
}

/// The refusal of a zero-argument `def`'s tail loop past [`Limits::outputs`]: the shipped tail
/// loop's (`f/0: maximum outputs exceeded`, #5379).
fn loop_outputs_refusal(name: &str) -> Raise {
    Raise::Fatal(outputs_refusal(
        name.strip_prefix("_sp_").unwrap_or(name),
        0,
    ))
}

/// `RANGE`'s first output, as the shipped evaluator's `range` emits it (#3103, #6064): over
/// integer bounds an integer literal's spelling is dropped except `-0`'s, and over a float bound
/// the literals `range_from_literal_override` names keep theirs. So `range(0; 1) | -.` is `-0`, as
/// in jq and on the shipped route.
fn range_start(start: OwnedValue, end: &OwnedValue) -> OwnedValue {
    let is_float = |v: &OwnedValue| {
        matches!(
            v,
            OwnedValue::Float(_) | OwnedValue::NumberLiteral(NumberRepr::Float(_), _)
        )
    };
    let keep = if is_float(&start) || is_float(end) {
        super::super::eval::range_from_literal_override(&start).is_some()
    } else {
        matches!(&start, OwnedValue::NumberLiteral(NumberRepr::Int(0), text) if text.starts_with('-'))
    };
    match start {
        OwnedValue::NumberLiteral(NumberRepr::Int(i), _) if !keep => OwnedValue::Int(i),
        other => other,
    }
}

/// `range/3`'s first output, as the shipped route's `range` emits it: an integer literal's
/// spelling is dropped, unless it is `-0` or an integer a double cannot hold, which jq prints as
/// written. So `0 as $x | range($x; 3; 1) | -.` starts at `-0`, as in jq.
fn range_by_start(value: OwnedValue) -> OwnedValue {
    match value {
        OwnedValue::NumberLiteral(NumberRepr::Int(i), text)
            if !(i == 0 && text.starts_with('-'))
                && super::super::eval::jq_int_within_exact_f64_range(i) =>
        {
            OwnedValue::Int(i)
        }
        other => other,
    }
}

/// The number of elements `EACH` visits in `container`.
fn length(container: &OwnedValue) -> usize {
    match container {
        OwnedValue::Array(items) => items.len(),
        OwnedValue::Object(map) => map.len(),
        _ => 0,
    }
}

/// The `i`th element `EACH` visits in `container`: an array's, or an object's value in its
/// stored order.
fn element(container: &OwnedValue, i: usize) -> OwnedValue {
    match container {
        OwnedValue::Array(items) => items[i].clone(),
        OwnedValue::Object(map) => map.iter_stored().as_slice()[i].1.clone(),
        _ => OwnedValue::Null,
    }
}

/// Whether `base` is an array, an object or a string that no other value shares, which `+` then
/// adds to in place ([`add_owned`], #8085).
///
/// The machine compiles `l + r` as jq's `gen_binop` does (`DUP`, `r`, `SWAP`, `l`, the operator),
/// so once `r` has run, a left operand that `LOADVN` moved out of a fold's state, or that a call
/// handed back, is held by the operator alone. jq's `f_plus` frees its input before
/// `jv_array_concat` (or `jv_object_merge`, `jv_string_concat`), which then appends to that
/// only reference: `reduce f as $x ([]; . + [$x])` is linear in jq. `combine` borrows both
/// operands, so it copied the whole left operand at every step instead, and a fold the machine
/// runs (one whose source makes a call) was quadratic in its state. The shipped `reduce` adds in
/// place ([`Interp::append_step`], [`Interp::grow_step`]).
#[inline(always)]
fn adds_in_place(base: &OwnedValue) -> bool {
    match base {
        OwnedValue::Array(items) => !items.is_shared(),
        OwnedValue::Object(map) => !map.is_shared(),
        OwnedValue::String(s) => !s.is_aliased(),
        _ => false,
    }
}

/// Whether `base + operand` raises no error, for `base` an array, an object or a string: the
/// operand is `null` or of `base`'s own kind. Anything else is `combine`'s type error.
fn adds(base: &OwnedValue, operand: &OwnedValue) -> bool {
    matches!(
        (base, operand),
        (_, OwnedValue::Null)
            | (OwnedValue::Array(_), OwnedValue::Array(_))
            | (OwnedValue::Object(_), OwnedValue::Object(_))
            | (OwnedValue::String(_), OwnedValue::String(_))
    )
}

/// `base + operand`, written into `base` ([`adds_in_place`], [`adds`]): the value `combine`
/// answers, with what is added promoted as [`Interp::append_step`] and [`Interp::grow_step`]
/// promote it. `null`, `[]` and `{}` add nothing, which keeps `base` itself (`binop_keeps`).
fn add_in_place(base: &mut OwnedValue, operand: &OwnedValue) {
    match (base, operand) {
        (OwnedValue::Array(items), OwnedValue::Array(more)) if !more.is_empty() => {
            let mut vec = items.make_vec();
            let at = vec.len();
            vec.extend(more.iter().cloned());
            vec[at..].iter_mut().for_each(promote_built);
        }
        (OwnedValue::Object(map), OwnedValue::Object(more)) => {
            for (k, v) in more.iter_stored() {
                let mut key = k.clone();
                key.promote();
                let mut value = v.clone();
                promote_built(&mut value);
                map.insert_shared(key, value);
            }
        }
        (OwnedValue::String(s), OwnedValue::String(more)) => {
            s.push_str(more);
            s.promote();
        }
        _ => {}
    }
}

/// Whether [`Insn::Bin`] or [`Insn::BinK`] hands `l op r` to [`add_owned`]: a `+` whose left
/// operand is an array, an object or a string. Asked before the operand is moved, so a numeric
/// `+` (and every other operator) takes `combine` exactly as before, with nothing moved or
/// dropped on its way (#8085).
#[inline(always)]
fn adds_owned(op: ArithOp, l: &OwnedValue) -> bool {
    matches!(op, ArithOp::Add)
        && matches!(
            l,
            OwnedValue::Array(_) | OwnedValue::Object(_) | OwnedValue::String(_)
        )
}

/// `l + r` for an operator instruction that owns its left operand ([`adds_owned`]): added to in
/// place when no other value holds `l` ([`adds_in_place`]), as jq's `f_plus` does once it has
/// freed its input, so `reduce f as $x ([]; . + [$x])` is linear (#8085); `combine`'s answer
/// otherwise. A left operand a live fork point still reaches is popped as a copy
/// ([`Stack::pop`]), so it is shared and taken by `combine`, which leaves it as it was. Out of
/// line, so the dispatch loop's numeric `+` does not carry it.
#[inline(never)]
fn add_owned(mut l: OwnedValue, r: &OwnedValue) -> Result<OwnedValue, EvalError> {
    if adds_in_place(&l) && adds(&l, r) {
        add_in_place(&mut l, r);
        return Ok(l);
    }
    combine(ArithOp::Add, &l, r)
}

/// Whether `v` holds a string, number literal or (with `keys`) object key with no storage of its
/// own ([`promote_native`]).
fn unpromoted(v: &OwnedValue, keys: bool) -> bool {
    match v {
        OwnedValue::String(s) => !s.is_shared(),
        OwnedValue::NumberLiteral(_, spelling) | OwnedValue::SpelledScalar(_, spelling) => {
            !spelling.is_shared()
        }
        OwnedValue::Array(items) => items.iter().any(|item| unpromoted(item, keys)),
        OwnedValue::Object(map) => map
            .iter_stored()
            .any(|(key, value)| (keys && !key.is_shared()) || unpromoted(value, keys)),
        OwnedValue::Null | OwnedValue::Bool(_) | OwnedValue::Int(_) | OwnedValue::Float(_) => false,
    }
}

/// Give every string, number literal and key of a native leaf's output storage of its own
/// (#8248), as `promote_built` gives a C builtin's, but through shared containers too: the
/// existing evaluator can answer one container twice (`[paths(., .)]` repeats each path), and
/// a container it shares with the leaf's input holds nothing unpromoted, so only one it built
/// is copied and promoted, and the input's own storage is left as it is. Keys only where the run
/// hands keys out (`keys`, `Interp::key_ids`), as the document's own are.
fn promote_native(v: &mut OwnedValue, keys: bool) {
    if !unpromoted(v, keys) {
        return;
    }
    match v {
        OwnedValue::String(s) => s.promote(),
        OwnedValue::NumberLiteral(_, spelling) | OwnedValue::SpelledScalar(_, spelling) => {
            spelling.promote();
        }
        OwnedValue::Array(items) => items.iter_mut().for_each(|item| promote_native(item, keys)),
        OwnedValue::Object(map) => {
            if keys {
                map.promote_keys();
            }
            map.values_mut()
                .for_each(|value| promote_native(value, keys));
        }
        OwnedValue::Null | OwnedValue::Bool(_) | OwnedValue::Int(_) | OwnedValue::Float(_) => {}
    }
}

/// The slots a leaf reads its free variables from, borrowed for the leaf's run (#7977 step 3):
/// the leaf's variables, by name and `(level, index)` from the frame it runs in.
pub(super) struct LeafView<'v> {
    vars: &'v [(Box<str>, u16, u16)],
    frames: &'v Stack<FrameRec>,
    slots: Slots<'v>,
}

impl LeafView<'_> {
    /// `LOADV` of the leaf's free variable `name`, or `None` when the leaf has none of that name
    /// (a name the leaf binds itself is found before the view is asked).
    pub(super) fn var(&self, name: &str) -> Option<OwnedValue> {
        let i = self.vars.iter().position(|(n, ..)| **n == *name)?;
        Some(self.value_at(i))
    }

    /// The value of the leaf's variable `i`, as it sits in its slot: `None` for a slot that holds
    /// no value as a value (a closure, a node of the document), which the general path reads.
    fn var_ref(&self, i: usize) -> Option<&OwnedValue> {
        let at = self.slot_of(i);
        match self.slots {
            Slots::Owned(slots) => match &slots[at] {
                Slot::Val(v) => Some(v),
                _ => None,
            },
            Slots::Doc(slots, _) => match &slots[at] {
                Slot::Val(DocVal::Owned(v)) => Some(v),
                Slot::Val(DocVal::Pos(p)) => Some(&p.value),
                _ => None,
            },
        }
    }

    /// Where the leaf's variable `i` sits in the slots.
    fn slot_of(&self, i: usize) -> usize {
        let (_, level, idx) = &self.vars[i];
        let mut f = self.frames.index;
        for _ in 0..*level {
            f = self.frames.data[f as usize].value.env as isize;
        }
        self.frames.data[f as usize].value.base as usize + *idx as usize
    }

    /// [`Self::var`] of the leaf's variable `i`.
    fn value_at(&self, i: usize) -> OwnedValue {
        let at = self.slot_of(i);
        match self.slots {
            Slots::Owned(slots) => match &slots[at] {
                Slot::Val(v) => v.clone(),
                _ => OwnedValue::Null,
            },
            Slots::Doc(slots, doc) => match &slots[at] {
                Slot::Val(DocVal::Owned(v)) => v.clone(),
                Slot::Val(DocVal::Pos(p)) => p.value.clone(),
                // A run over a document promotes every variable a leaf reads before the leaf
                // runs ([`Vm::promote_vars`]), so for non-extension runs this only triggers if
                // missed; in extension runs `promote_vars` keeps `DocVal::Node` slots intact so
                // later reads still see the node's position (#8611).
                Slot::Val(DocVal::Node(n)) => doc
                    .and_then(|d| d.owned(*n).ok())
                    .unwrap_or(OwnedValue::Null),
                _ => OwnedValue::Null,
            },
        }
    }
}

/// Open `.[]` / `.[]?` level in a lazy [`ChainWalk`] (#8358).
struct ChainFrame {
    /// Index in `Chain::steps` of the [`ChainStep::Each`] that opened this frame.
    step: usize,
    /// Length of `ChainWalk::path` before this frame pushed its key.
    path_len: usize,
    /// Remaining keys to iterate for this container.
    keys: ChainKeys,
}

/// Remaining keys of one [`ChainFrame`]: an array needs only a cursor (`next..len`), holding no
/// handle on the array or its elements; an object holds only its remaining keys.
enum ChainKeys {
    Array { next: usize, len: usize },
    Object { keys: Vec<OwnedValue>, next: usize },
}

/// Lazy walker for [`compile::Insn::ChainWalk`] (#8358): yields each path (and optionally the leaf
/// value at it) of a [`compile::Chain`] one at a time against the value in `value_slot`, holding
/// no extra `Rc` on any container so `SetPath` mutates uniquely-owned trees in place and errors
/// fire in jq's lazy element order.
pub(super) struct ChainWalk {
    /// Index into `Code::chains`.
    chain: u32,
    /// Absolute index of the source value slot in [`Vm::slots`].
    value_slot: usize,
    /// Absolute index of the path-destination slot in [`Vm::slots`], or `usize::MAX` to push the
    /// path array itself.
    at_slot: usize,
    /// Current path prefix.
    path: Vec<OwnedValue>,
    /// Open `Each` frames, innermost on top; empty iff no further paths can remain.
    frames: Vec<ChainFrame>,
    /// Whether the first step has started.
    started: bool,
}

impl ChainWalk {
    fn new(chain: u32, value_slot: usize, at_slot: usize, depth: usize) -> Self {
        Self {
            chain,
            value_slot,
            at_slot,
            path: Vec::with_capacity(depth),
            frames: Vec::new(),
            started: false,
        }
    }

    fn more(&self) -> bool {
        !self.frames.is_empty()
    }

    fn navigate_prefix<'a>(root: &'a OwnedValue, path: &[OwnedValue]) -> &'a OwnedValue {
        const NULL: OwnedValue = OwnedValue::Null;
        let mut cur = root;
        for key in path {
            cur = match (cur, key) {
                (OwnedValue::Object(map), OwnedValue::String(k)) => {
                    map.get(k.as_str()).unwrap_or(&NULL)
                }
                (OwnedValue::Array(items), OwnedValue::Int(_)) => {
                    array_index(items.len(), key).map_or(&NULL, |i| &items[i])
                }
                // patchcov: coverage tolerate-line reason="unreachable: resume_frame only navigates prefixes of existing containers"
                _ => &NULL,
            };
        }
        cur
    }

    fn lookup_key<'a>(
        it: &Interp<'_>,
        cur: &'a OwnedValue,
        key: &OwnedValue,
        optional: bool,
    ) -> Result<Option<&'a OwnedValue>, Raise> {
        const NULL: OwnedValue = OwnedValue::Null;
        match (cur, key) {
            (OwnedValue::Object(map), OwnedValue::String(k)) => {
                Ok(Some(map.get(k.as_str()).unwrap_or(&NULL)))
            }
            (OwnedValue::Array(items), OwnedValue::Int(_)) => Ok(Some(
                array_index(items.len(), key).map_or(&NULL, |i| &items[i]),
            )),
            (OwnedValue::Null, OwnedValue::String(_) | OwnedValue::Int(_)) => Ok(Some(&NULL)),
            _ if optional => Ok(None),
            _ => match it.jv_get(cur, key) {
                Err(raise) => Err(raise),
                // patchcov: coverage tolerate-line reason="unreachable: non-object/array/null lookup by string or integer always raises in jv_get"
                Ok(_) => Err(unsupported("static chain key lookup answered")),
            },
        }
    }

    fn resume_frame<'a>(&mut self, root: &'a OwnedValue) -> Option<(usize, &'a OwnedValue)> {
        let frame = self.frames.last_mut()?;
        let (key, exhausted) = match &mut frame.keys {
            ChainKeys::Array { next, len } => {
                let i = *next;
                *next += 1;
                (OwnedValue::Int(i as i64), *next >= *len)
            }
            ChainKeys::Object { keys, next } => {
                let k = core::mem::replace(&mut keys[*next], OwnedValue::Null);
                *next += 1;
                (k, *next >= keys.len())
            }
        };
        let step = frame.step + 1;
        let path_len = frame.path_len;
        if exhausted {
            self.frames.pop();
        }
        self.path.truncate(path_len);
        self.path.push(key);
        Some((step, Self::navigate_prefix(root, &self.path)))
    }

    /// Advance to the next path (and leaf value when `want_leaf` is true).
    fn next_item(
        &mut self,
        it: &Interp<'_>,
        steps: &[ChainStep],
        root: &OwnedValue,
        want_leaf: bool,
    ) -> Result<Option<(OwnedValue, Option<OwnedValue>)>, Raise> {
        let (mut step_idx, mut cur) = if !self.started {
            self.started = true;
            (0usize, root)
        } else {
            self.resume_frame(root)
                .expect("Kind::Chain is only forked when frames is non-empty")
        };
        loop {
            if step_idx == steps.len() {
                let path = OwnedValue::Array(self.path.iter().cloned().collect());
                let leaf = want_leaf.then(|| cur.clone());
                return Ok(Some((path, leaf)));
            }
            let Some(next) = (match &steps[step_idx] {
                ChainStep::Key { key, optional } => {
                    Self::lookup_key(it, cur, key, *optional)?.map(|next_cur| {
                        self.path.push(key.clone());
                        (step_idx + 1, next_cur)
                    })
                }
                ChainStep::Each { optional } => match cur {
                    OwnedValue::Array(items) if !items.is_empty() => {
                        let path_len = self.path.len();
                        let len = items.len();
                        self.path.push(OwnedValue::Int(0));
                        if len > 1 {
                            self.frames.push(ChainFrame {
                                step: step_idx,
                                path_len,
                                keys: ChainKeys::Array { next: 1, len },
                            });
                        }
                        Some((step_idx + 1, &items[0]))
                    }
                    OwnedValue::Object(map) if !map.is_empty() => {
                        let path_len = self.path.len();
                        let mut iter = map.iter_stored();
                        let (first_key, first_val) = iter.next().expect("non-empty object");
                        self.path.push(object_key(first_key));
                        let rest_keys: Vec<OwnedValue> = iter.map(|(k, _)| object_key(k)).collect();
                        if !rest_keys.is_empty() {
                            self.frames.push(ChainFrame {
                                step: step_idx,
                                path_len,
                                keys: ChainKeys::Object {
                                    keys: rest_keys,
                                    next: 0,
                                },
                            });
                        }
                        Some((step_idx + 1, first_val))
                    }
                    OwnedValue::Array(_) | OwnedValue::Object(_) => None,
                    _ if *optional => None,
                    _ => {
                        return Err(
                            match it.each(cur.clone(), Reg::top(), false, &mut |_, _| Ok(())) {
                                Err(raise) => raise,
                                // patchcov: coverage tolerate-line reason="unreachable: non-array/object iterate always raises"
                                Ok(()) => unsupported("iterate answered"),
                            },
                        );
                    }
                },
            }) else {
                match self.resume_frame(root) {
                    Some((s, c)) => {
                        step_idx = s;
                        cur = c;
                        continue;
                    }
                    None => return Ok(None),
                }
            };
            (step_idx, cur) = next;
        }
    }
}

/// `..` over a value, one node at a time after the value itself (#7946's review): jq's
/// `recurse(.[]?)`, every node below the input in pre-order, each container's elements in the
/// order `EACH` visits them ([`element`]), so what it hands out is what the prelude's walk handed
/// out, the same handles. It holds the containers it has entered, so a consumer that stops early
/// stops the walk, and a value nested past the native stack is walked on the heap.
pub(super) struct Descent {
    /// The containers entered, each with the index of its next element; none is left with no
    /// element to visit.
    stack: Vec<(OwnedValue, usize)>,
}

impl Descent {
    /// Whether another node remains.
    fn more(&self) -> bool {
        !self.stack.is_empty()
    }

    /// The next node, entering it when it has elements of its own.
    fn next(&mut self) -> Option<OwnedValue> {
        let (container, next) = self.stack.last_mut()?;
        let node = element(container, *next);
        *next += 1;
        if *next >= length(container) {
            self.stack.pop();
        }
        if length(&node) > 0 {
            self.stack.push((node.clone(), 0));
        }
        Some(node)
    }
}

/// `paths` over a value, one path at a time (#8357): jq's `path(..) | select(length > 0)`, every
/// node's path below the input in pre-order, an array's elements by index and an object's values
/// in its stored order, as the shipped `collect_paths` lists them. It holds the containers it has
/// entered, not the paths it has handed out, so a consumer that stops early (`first(paths)`) stops
/// the walk, and a value nested past the native stack is walked on the heap.
pub(super) struct PathWalk {
    /// The containers entered, the input first, each with the index of its next element; none is
    /// left with no element to visit ([`Self::settle`]).
    stack: Vec<(OwnedValue, usize)>,
    /// The keys from the input to the container on top of `stack`.
    path: Vec<OwnedValue>,
    /// Whether to yield only childless nodes (`leaf_paths`, #8533) rather than every non-root
    /// node (`paths`, #8357).
    leaves: bool,
    /// Pending root leaf `[]` when `leaves` is true and the input itself is childless.
    root_leaf: bool,
}

impl PathWalk {
    pub(super) fn new(input: OwnedValue) -> Self {
        let mut walk = Self {
            stack: alloc::vec![(input, 0)],
            path: Vec::new(),
            leaves: false,
            root_leaf: false,
        };
        walk.settle();
        walk
    }

    pub(super) fn leaves(input: OwnedValue) -> Self {
        if length(&input) == 0 {
            return Self {
                stack: Vec::new(),
                path: Vec::new(),
                leaves: true,
                root_leaf: true,
            };
        }
        Self {
            stack: alloc::vec![(input, 0)],
            path: Vec::new(),
            leaves: true,
            root_leaf: false,
        }
    }

    /// Whether another path remains.
    pub(super) fn more(&self) -> bool {
        self.root_leaf || !self.stack.is_empty()
    }

    /// Leave every container with no element left to visit.
    fn settle(&mut self) {
        while let Some((container, next)) = self.stack.last() {
            if *next < length(container) {
                return;
            }
            self.stack.pop();
            // The input has no key of its own.
            if !self.stack.is_empty() {
                self.path.pop();
            }
        }
    }

    /// The next path, entering its node when the node has elements of its own.
    pub(super) fn next(&mut self) -> Option<OwnedValue> {
        if self.root_leaf {
            self.root_leaf = false;
            return Some(OwnedValue::Array(ArrayVec::new()));
        }
        loop {
            let (container, next) = self.stack.last_mut()?;
            let i = *next;
            *next += 1;
            let (key, child) = match container {
                OwnedValue::Array(items) => {
                    let node = &items[i];
                    let child = (length(node) > 0).then(|| node.clone());
                    (OwnedValue::Int(i as i64), child)
                }
                OwnedValue::Object(map) => {
                    let (key, node) = &map.iter_stored().as_slice()[i];
                    let mut key = OwnedValue::String(key.clone());
                    let child = if length(node) > 0 {
                        super::super::eval::share_path_component(&mut key);
                        Some(node.clone())
                    } else {
                        None
                    };
                    (key, child)
                }
                // patchcov: coverage tolerate-line reason="unreachable: settle leaves only a container with an element to visit"
                _ => return None,
            };
            self.path.push(key);
            if let Some(child) = child {
                self.stack.push((child, 0));
                if self.leaves {
                    continue;
                }
                return Some(OwnedValue::Array(ArrayVec::from_slice(&self.path)));
            }
            let out = OwnedValue::Array(ArrayVec::from_slice(&self.path));
            self.path.pop();
            self.settle();
            return Some(out);
        }
    }
}

/// One entered container frame of [`DocPathWalk`] (#8363).
enum DocFrame {
    /// An array node whose next element to visit is `next` (with its [`NodeKind`]), at `index`.
    /// Once a container element is entered, `next` is `None` and `prev` holds that element's node
    /// id so [`DocPathWalk::settle`] steps to the following sibling when the child container finishes.
    Array {
        node: usize,
        next: Option<(usize, NodeKind)>,
        prev: usize,
        index: usize,
    },
    /// An object node whose effective `(key, value_node, kind)` entries were validated once on entry.
    Object {
        fields: Vec<(OwnedValue, usize, NodeKind)>,
        next: usize,
    },
}

/// `paths` and `leaf_paths` streamed directly over a document's index ([`DocNodes`], #8363),
/// one path per resume, without materializing the document root first. Matches `collect_paths_generic`
/// on delimiter checks, empty-container gaps (`[,]`/`{,}`), and duplicate-key collapsing.
pub(super) struct DocPathWalk {
    stack: Vec<DocFrame>,
    path: Vec<OwnedValue>,
    leaves: bool,
    root_leaf: bool,
}

impl DocPathWalk {
    pub(super) fn new(doc: &dyn DocNodes, root: usize, leaves: bool) -> Result<Self, EvalError> {
        let mut walk = Self {
            stack: Vec::new(),
            path: Vec::new(),
            leaves,
            root_leaf: false,
        };
        let kind = doc.kind(root);
        let entered = walk.enter(doc, root, kind)?;
        if !entered && leaves {
            walk.root_leaf = true;
        }
        Ok(walk)
    }

    pub(super) fn more(&self) -> bool {
        self.root_leaf || !self.stack.is_empty()
    }

    /// Enter `node` (known to have `kind`) if it is a non-empty container, pushing its frame onto
    /// `self.stack` and returning `Ok(true)`. Returns `Ok(false)` for a scalar or a genuinely empty
    /// container after checking its empty-container gap.
    fn enter(
        &mut self,
        doc: &dyn DocNodes,
        node: usize,
        kind: NodeKind,
    ) -> Result<bool, EvalError> {
        match kind {
            NodeKind::Scalar => Ok(false),
            NodeKind::Array => match doc.path_array_first(node)? {
                Some((first, first_kind)) => {
                    self.stack.push(DocFrame::Array {
                        node,
                        next: Some((first, first_kind)),
                        prev: 0,
                        index: 0,
                    });
                    Ok(true)
                }
                None => Ok(false),
            },
            NodeKind::Object => {
                let mut fields = Vec::new();
                doc.path_object_fields(node, &mut fields)?;
                if fields.is_empty() {
                    return Ok(false);
                }
                self.stack.push(DocFrame::Object { fields, next: 0 });
                Ok(true)
            }
        }
    }

    /// Leave every exhausted container frame and resolve any pending array sibling step so the top
    /// frame (if any) always holds a ready child.
    fn settle(&mut self, doc: &dyn DocNodes) -> Result<(), EvalError> {
        loop {
            match self.stack.last_mut() {
                None => return Ok(()),
                Some(DocFrame::Object { fields, next }) => {
                    if *next < fields.len() {
                        return Ok(());
                    }
                }
                Some(DocFrame::Array {
                    node, next, prev, ..
                }) => {
                    if next.is_some() {
                        return Ok(());
                    }
                    if let Some(elem) = doc.path_array_next(*node, *prev)? {
                        *next = Some(elem);
                        return Ok(());
                    }
                }
            }
            self.stack.pop();
            if !self.stack.is_empty() {
                self.path.pop();
            }
        }
    }

    /// The next path, entering its node when the node is a non-empty container.
    pub(super) fn next(&mut self, doc: &dyn DocNodes) -> Result<Option<OwnedValue>, EvalError> {
        if self.root_leaf {
            self.root_leaf = false;
            return Ok(Some(OwnedValue::Array(ArrayVec::new())));
        }
        loop {
            let (key, child_node, child_kind) = match self.stack.last_mut() {
                None => return Ok(None),
                Some(DocFrame::Array {
                    next, prev, index, ..
                }) => {
                    let Some((elem, kind)) = next.take() else {
                        // patchcov: coverage tolerate reason="unreachable: settle always resolves pending array siblings"
                        self.settle(doc)?;
                        continue;
                        // patchcov: coverage end
                    };
                    let i = *index;
                    *index += 1;
                    *prev = elem;
                    (OwnedValue::Int(i as i64), elem, kind)
                }
                Some(DocFrame::Object { fields, next }) => {
                    let i = *next;
                    *next += 1;
                    let (key, val_node, val_kind) = &mut fields[i];
                    let key = core::mem::replace(key, OwnedValue::Null);
                    (key, *val_node, *val_kind)
                }
            };
            self.path.push(key);
            if self.enter(doc, child_node, child_kind)? {
                if self.leaves {
                    continue;
                }
                return Ok(Some(OwnedValue::Array(ArrayVec::from_slice(&self.path))));
            }
            let out = OwnedValue::Array(ArrayVec::from_slice(&self.path));
            self.path.pop();
            self.settle(doc)?;
            return Ok(Some(out));
        }
    }
}

/// Outcome of [`fast_answer`]: either the answered value/error (consuming `input` when a shape
/// moves from it, #8362) or the untouched `input` handed back for the general path.
enum FastAnswer {
    Hit(Result<OwnedValue, EvalError>),
    Miss(OwnedValue),
}

/// What a leaf of a cheap shape answers over `input` and its variables ([`compile::FastLeaf`],
/// #8221): its value or the error it raises, or [`FastAnswer::Miss`] for the general path:
/// `Interp::eval` over the same leaf.
#[inline]
fn fast_answer(
    mode: EvalTag,
    fast: &compile::FastLeaf,
    view: &LeafView<'_>,
    input: OwnedValue,
) -> FastAnswer {
    match fast {
        compile::FastLeaf::Length => match &input {
            OwnedValue::Null => FastAnswer::Hit(Ok(OwnedValue::Int(0))),
            OwnedValue::String(s) => FastAnswer::Hit(Ok(OwnedValue::Int(s.chars().count() as i64))),
            OwnedValue::Array(items) => FastAnswer::Hit(Ok(OwnedValue::Int(items.len() as i64))),
            OwnedValue::Object(map) => FastAnswer::Hit(Ok(OwnedValue::Int(map.len() as i64))),
            OwnedValue::Int(i) => FastAnswer::Hit(Ok(super::super::eval::numeric_length_owned::<
                JqSemantics,
            >(OwnedValue::Int(*i)))),
            OwnedValue::Float(f) => FastAnswer::Hit(Ok(OwnedValue::Float(f.abs()))),
            OwnedValue::NumberLiteral(..) => {
                match super::super::eval::jq_literal_length(input.clone()) {
                    Some(v) => FastAnswer::Hit(Ok(v)),
                    // patchcov: coverage tolerate-line reason="fallback for non-negatable or NaN NumberLiteral"
                    None => FastAnswer::Miss(input),
                }
            }
            OwnedValue::Bool(_) => FastAnswer::Hit(Err(EvalError::has_no_length(&input))),
            // patchcov: coverage tolerate-line reason="unreachable: FastLeaf::Length is only compiled in jq mode, which produces no SpelledScalar"
            OwnedValue::SpelledScalar(..) => FastAnswer::Miss(input),
        },
        // The shipped builtin's own code, moving uniquely owned rows (#8355, #8362).
        compile::FastLeaf::Transpose => FastAnswer::Hit(
            super::super::eval::transpose_into_owned::<JqSemantics>(input),
        ),
        compile::FastLeaf::Contains(needle) => {
            let Some(needle) = (match needle {
                compile::Needle::Const(v) => Some(v),
                compile::Needle::Var(i) => view
                    .var_ref(*i)
                    .filter(|v| nests_at_most(v, compile::CONTAINS_FAST_DEPTH)),
            }) else {
                return FastAnswer::Miss(input);
            };
            match super::super::eval::owned_contains_verdict::<JqSemantics>(&input, needle) {
                Some(v) => FastAnswer::Hit(Ok(v)),
                None => FastAnswer::Miss(input),
            }
        }
        other => match fast_value(mode, other, view, &input) {
            Some(v) => FastAnswer::Hit(Ok(v)),
            None => FastAnswer::Miss(input),
        },
    }
}

/// Whether `v` nests at most `depth` levels of arrays and objects below itself.
///
/// Memoizes each shared container by its storage key (#8391) so a shared DAG of depth <= `depth`
/// is visited once per distinct container rather than once per path (`2^depth`).
pub(super) fn nests_at_most(v: &OwnedValue, depth: usize) -> bool {
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum Key {
        Array(usize, usize, usize),
        Object(usize, usize),
    }
    enum Kids<'a> {
        Array(&'a [OwnedValue]),
        Object(&'a FieldMap<OwnedValue>),
    }
    fn height(
        v: &OwnedValue,
        at: usize,
        limit: usize,
        memo: &mut alloc::collections::BTreeMap<Key, usize>,
    ) -> Option<usize> {
        let (key, kids) = match v {
            OwnedValue::Array(items) => (
                items.is_shared().then(|| {
                    let (a, b, c) = items.storage_key();
                    Key::Array(a, b, c)
                }),
                Kids::Array(items),
            ),
            OwnedValue::Object(map) => (
                map.is_shared().then(|| {
                    let (a, b) = map.storage_key();
                    Key::Object(a, b)
                }),
                Kids::Object(map),
            ),
            _ => return Some(0),
        };
        if let Some(key) = &key {
            if let Some(&h) = memo.get(key) {
                return (at + h <= limit).then_some(h);
            }
        }
        if at >= limit {
            return None;
        }
        let mut max_child = 0usize;
        match kids {
            Kids::Array(items) => {
                for kid in items {
                    max_child = max_child.max(height(kid, at + 1, limit, memo)?);
                }
            }
            Kids::Object(map) => {
                for kid in map.values() {
                    max_child = max_child.max(height(kid, at + 1, limit, memo)?);
                }
            }
        }
        let h = 1 + max_child;
        if let Some(key) = key {
            memo.insert(key, h);
        }
        Some(h)
    }
    let mut memo = alloc::collections::BTreeMap::new();
    height(v, 0, depth, &mut memo).is_some()
}

/// [`fast_answer`] of the shapes that answer a value or leave it to the general path.
#[inline]
fn fast_value(
    mode: EvalTag,
    fast: &compile::FastLeaf,
    view: &LeafView<'_>,
    input: &OwnedValue,
) -> Option<OwnedValue> {
    match fast {
        compile::FastLeaf::Length
        | compile::FastLeaf::Transpose
        | compile::FastLeaf::Contains(_) => None,
        compile::FastLeaf::Interpolation(parts) => {
            let mut text = String::new();
            for part in parts {
                match part {
                    compile::FastPart::Text(t) => text.push_str(t),
                    compile::FastPart::Var(i) => match view.var_ref(*i)? {
                        OwnedValue::String(s) => text.push_str(s.as_str()),
                        v => text.push_str(&to_string_in(mode, v)),
                    },
                }
            }
            Some(string(&text))
        }
        compile::FastLeaf::Trim { suffix, var } => {
            let (OwnedValue::String(s), OwnedValue::String(affix)) = (input, view.var_ref(*var)?)
            else {
                return None;
            };
            let (s, affix) = (s.as_str(), affix.as_str());
            let trimmed = if *suffix {
                s.strip_suffix(affix)
            } else {
                s.strip_prefix(affix)
            };
            trimmed.map(string)
        }
        compile::FastLeaf::Slice { start, end } => slice_static(input, *start, *end),
        compile::FastLeaf::Fold(fold) => {
            let OwnedValue::Array(items) = input else {
                return None;
            };
            match fold {
                compile::Fold::Reverse => Some(OwnedValue::array_from(
                    items.iter().rev().cloned().collect(),
                )),
                compile::Fold::ReverseLength => Some(OwnedValue::Int(items.len() as i64)),
                _ if items.len() > compile::FOLD_FAST_ELEMENTS => None,
                // `reduce .[] as $x (null; . + $x)`, the prelude's `add` and the machine's own `+`.
                compile::Fold::Add => {
                    let mut sum = OwnedValue::Null;
                    for item in items {
                        sum = combine_in(mode, ArithOp::Add, &sum, item).ok()?;
                    }
                    Some(sum)
                }
                // Every level, on a stack of its own: a value nested past the native stack is
                // flattened as the prelude's fold flattened it.
                compile::Fold::Flatten => {
                    let mut out = Vec::new();
                    let mut stack = alloc::vec![items.iter()];
                    while let Some(top) = stack.last_mut() {
                        match top.next() {
                            Some(OwnedValue::Array(inner)) => stack.push(inner.iter()),
                            Some(item) => out.push(item.clone()),
                            None => {
                                stack.pop();
                            }
                        }
                    }
                    Some(OwnedValue::array_from(out))
                }
            }
        }
    }
}

/// A program the machine takes, compiled ([`decide`]): what [`run`] runs, on as many documents as
/// the caller keeps it for.
pub(super) struct Compiled {
    code: Code,
    /// [`hands_out_keys`] of the program, which [`Interp::prepare`] asks for each document.
    keys: bool,
    /// The stacks the last document's run left ([`Spare`]): nothing of a run's state, only
    /// allocations, which the next document's run reuses.
    spare: core::cell::Cell<Spare>,
    /// [`Compiled::spare`] of the runs over a document read through its index ([`run_over`]).
    doc_spare: core::cell::Cell<Spare<DocVal>>,
}

impl Compiled {
    /// Whether the program can hand a key out ([`hands_out_keys`]), decided with the code.
    pub(super) fn hands_out_keys(&self) -> bool {
        self.keys
    }

    /// Whether a run of the code can ask a value's identity ([`Code::identities`]).
    pub(super) fn identities(&self) -> bool {
        self.code.identities
    }

    /// The mode the program was compiled in (#7977 step 10): the mode of its operators, its
    /// builtins and its leaves, which the run's `Interp` takes too.
    pub(super) fn mode(&self) -> EvalTag {
        self.code.mode
    }

    /// Whether every output of `main` is guaranteed to be an owned value on the shipped evaluator
    /// too ([`compile::Code::owns_output`], #8643).
    pub(super) fn owns_output(&self) -> bool {
        self.code.owns_output
    }

    /// Whether the program holds one of succinctly's extensions ([`Code::extensions`], #8314): it
    /// runs over every document read through its index, and only there.
    pub(super) fn extensions(&self) -> bool {
        self.code.extensions
    }

    /// Whether the program reaches a builtin with an effect a second run would repeat
    /// ([`Code::effects`]: `input`, `debug`, `stderr`, `halt`, ...): `eval_lenient`, which can run
    /// a program again on the shipped route, keeps such a program there from the start (#8332).
    pub(super) fn effects(&self) -> bool {
        self.code.effects
    }

    /// Whether the program can run over a document read through its index ([`run_over`], #7977
    /// step 9): whether it reaches no path form the machine runs ([`Code::paths`]). A path form can
    /// ask a value's identity (`jv_identical`), which a node read twice, or a node and the value
    /// promoted from it, would not answer as jq's one tree does, so such a program materializes
    /// its document as before. One a native leaf runs is the shipped evaluator's (#8296).
    pub(super) fn reads_documents(&self) -> bool {
        !self.code.paths || self.code.keeps_nodes
    }
}

/// Run `program`, compiled ([`decide`]), on `input`, a prepared document, on the machine,
/// handing each output to `on_value` (which answers whether it wants more).
///
/// Out of line and cold, so the shipped routes' frames do not grow by the machine's.
#[cold]
#[inline(never)]
pub(super) fn run<'e>(
    it: &Interp<'e>,
    program: &'e Compiled,
    input: OwnedValue,
    on_value: &mut dyn FnMut(OwnedValue) -> bool,
) -> R {
    run_within(run_limits(), it, program, input, on_value)
}

/// The bounds of a run: [`SHIPPED`]'s, with the process's memory probe where a caller installed
/// one or its source (the CLI, #8064).
///
/// Without one (the library's case), a thread on which a caller registered a stack budget
/// (`jq::with_stack_budget`) bounds the run's control state by that budget's reach, where it is
/// below [`BUDGET`] (#8315): the shipped evaluators refuse a recursion once it has spent that
/// much native stack, and before the machine was on in the library such a caller had that bound
/// for every program. So `def f: 1 + f; f` on a 64 MiB thread with a 64 MiB budget is refused at
/// 32 MiB of the machine's stacks, not at a gigabyte. A thread with no budget keeps [`BUDGET`]:
/// there the shipped evaluators had no bound but the thread's stack, whose overflow ends the
/// process.
fn run_limits() -> Limits {
    let memory = memory_probe();
    let pending = probe_pending();
    // Whether a caller installed a probe or its source, not whether one was made: a source that
    // makes none (where the process's memory cannot be read) leaves the budget as it was, so it
    // does not change between the runs of one process.
    let bytes = if probe_installed() {
        BUDGET
    } else {
        super::super::eval::native_stack_reach().map_or(BUDGET, |reach| reach.min(BUDGET))
    };
    // The round and segment caps are one (`MAX_LOOP_SEGMENTS`), lowered together by a test
    // (`set_loop_rounds`, #8698).
    let rounds = loop_rounds() as u32;
    Limits {
        bytes,
        rounds,
        segments: rounds,
        collected: COLLECTED.load(Ordering::Relaxed),
        memory,
        lazy: pending.then_some(make_probe as fn() -> Option<MemoryProbe>),
        ..SHIPPED
    }
}

#[cfg(feature = "std")]
std::thread_local! {
    /// Pooled empty stack buffers recycled across unpinned library calls (#8643): an unpinned
    /// `Compiled` starts with empty `spare`/`doc_spare` cells and drops after one call, so
    /// without this every unpinned call allocated and freed all VM stack `Vec`s.
    static TLS_OWN_SPARE: core::cell::Cell<Spare> = core::cell::Cell::new(Spare::default());
    static TLS_DOC_SPARE: core::cell::Cell<Spare<DocVal>> =
        core::cell::Cell::new(Spare::default());
}

#[cfg(feature = "std")]
impl Drop for Compiled {
    fn drop(&mut self) {
        let doc = self.doc_spare.get_mut();
        if doc.data.capacity() > 0 {
            let taken = core::mem::take(doc);
            let _ = TLS_DOC_SPARE.try_with(|cell| {
                let mut prev = cell.take();
                if prev.data.capacity() < taken.data.capacity() {
                    prev = taken;
                }
                cell.set(prev);
            });
        }
        let own = self.spare.get_mut();
        if own.data.capacity() > 0 {
            let taken = core::mem::take(own);
            let _ = TLS_OWN_SPARE.try_with(|cell| {
                let mut prev = cell.take();
                if prev.data.capacity() < taken.data.capacity() {
                    prev = taken;
                }
                cell.set(prev);
            });
        }
    }
}

/// Borrow pooled empty stack buffers from `tls` into `spare` when `spare` has none, keeping
/// `spare.sampler` intact (tests can seed `sampler` before the first run).
#[cfg(feature = "std")]
fn take_tls_spare<V>(
    spare: &mut Spare<V>,
    tls: &'static std::thread::LocalKey<core::cell::Cell<Spare<V>>>,
) {
    if spare.data.capacity() == 0 {
        if let Ok(mut pooled) = tls.try_with(core::cell::Cell::take) {
            if pooled.data.capacity() > 0 {
                pooled.sampler = spare.sampler;
                *spare = pooled;
            }
        }
    }
}

/// [`run`] within `limits`.
fn run_within<'e>(
    limits: Limits,
    it: &Interp<'e>,
    program: &'e Compiled,
    input: OwnedValue,
    on_value: &mut dyn FnMut(OwnedValue) -> bool,
) -> R {
    if program.code.extensions {
        // #8611 Decision D2-b: extension programs over an already-materialized value run on
        // `Vm<DocVal>` with `doc: None` so `DocVal::Pos` tracks built-value positions.
        let spare = program.doc_spare.take();
        let mut vm = Vm::<DocVal>::with_spare(it, &program.code, limits, spare, None);
        let result = vm.exec(DocVal::Owned(input), &mut |v| on_value(v.owned_value()));
        program.doc_spare.set(vm.into_spare());
        return result;
    }
    // The vectors an earlier document of the run left, if no other run of this code holds them
    // (a nested one starts empty).
    #[allow(unused_mut)]
    let mut spare = program.spare.take();
    #[cfg(feature = "std")]
    take_tls_spare(&mut spare, &TLS_OWN_SPARE);
    let mut vm = Vm::with_spare(it, &program.code, limits, spare, None);
    let result = vm.exec(input, on_value);
    program.spare.set(vm.into_spare());
    result
}

/// [`run`] over a document read through its index (#7977 step 9): the input is the document's
/// root, a node, and each output is a node of it or an owned value. Nothing of the document is
/// materialized but what an operator, a constructor, a write or an `Interp` leaf reads; a leaf
/// whose input is a node runs on the shipped evaluator over the node ([`DocNodes::eval`]).
#[cold]
#[inline(never)]
pub(super) fn run_over<'e>(
    it: &Interp<'e>,
    program: &'e Compiled,
    doc: &dyn DocNodes,
    on_value: &mut dyn FnMut(DocVal) -> bool,
    restart: &mut bool,
) -> R {
    debug_assert!(program.reads_documents());
    let limits = run_limits();
    #[allow(unused_mut)]
    let mut spare = program.doc_spare.take();
    #[cfg(feature = "std")]
    take_tls_spare(&mut spare, &TLS_DOC_SPARE);
    let mut vm = Vm::with_spare(it, &program.code, limits, spare, Some(doc));
    let result = vm.exec(DocVal::Node(doc.root()), on_value);
    *restart = vm.restart.get();
    if vm.copied.get() {
        super::note_copied();
    }
    program.doc_spare.set(vm.into_spare());
    result
}

/// The vectors a run leaves for the next document of the same code (#7977 step 5): empty, each
/// with the capacity it grew to, cut back to [`KEEP_BYTES`]. A per-record run then allocates its
/// stacks once. Nothing else carries over: a run's bounds, counts and state are its own
/// [`Vm`]'s, and the budget charges a kept vector's capacity only as the run grows into it
/// ([`grow`]).
pub(super) struct Spare<V = OwnedValue> {
    data: Vec<Block<V>>,
    frames: Vec<Block<FrameRec>>,
    slots: Vec<Slot<V>>,
    forks: Vec<Fork<V>>,
    regs: Vec<Reg>,
    scratch: Vec<Slot<V>>,
    /// When the next document's run samples the process's memory.
    sampler: Sampler,
}

impl<V> Default for Spare<V> {
    fn default() -> Self {
        Self {
            data: Vec::new(),
            frames: Vec::new(),
            slots: Vec::new(),
            forks: Vec::new(),
            regs: Vec::new(),
            scratch: Vec::new(),
            sampler: Sampler::default(),
        }
    }
}

/// The most a kept vector holds on to between documents, so that a document that grew its
/// stacks near the budget does not leave that memory held, uncharged, for the rest of the run.
const KEEP_BYTES: usize = 64 << 10;

/// Empty `v` for the next document, keeping at most [`KEEP_BYTES`] of its capacity.
fn keep<T>(mut v: Vec<T>) -> Vec<T> {
    v.clear();
    let most = KEEP_BYTES / core::mem::size_of::<T>().max(1);
    if v.capacity() > most {
        v.shrink_to(most);
    }
    v
}

impl<'c, 'e, V: MValue> Vm<'c, 'e, V> {
    #[cfg(test)]
    fn new(it: &'c Interp<'e>, code: &'e Code, limits: Limits) -> Self {
        Self::with_spare(it, code, limits, Spare::default(), None)
    }

    /// A machine for one document, over the empty vectors `spare` (kept from an earlier
    /// document, or new), reading nodes through `doc` on a run over a document.
    fn with_spare(
        it: &'c Interp<'e>,
        code: &'e Code,
        limits: Limits,
        spare: Spare<V>,
        doc: Option<&'c dyn DocNodes>,
    ) -> Self {
        let mut limits = limits;
        if spare.sampler.failures >= PROBE_FAILURES {
            // An earlier document gave the probe up; so does this one.
            limits.memory = None;
            limits.lazy = None;
        }
        Self {
            it,
            code,
            doc,
            data: Stack::over(spare.data),
            frames: Stack::over(spare.frames),
            slots: spare.slots,
            forks: spare.forks,
            slots_cap: 0,
            forks_cap: 0,
            reg: Reg::top(),
            regs: spare.regs,
            regs_cap: 0,
            scratch: spare.scratch,
            limits,
            sampler: spare.sampler,
            memory_over: false,
            collected: 0,
            charges: Vec::new(),
            emitted: false,
            restart: Cell::new(false),
            copied: Cell::new(false),
            last_charged: (0, 0),
            last_sample: (0, 0),
            walk: WalkCharge::default(),
            #[cfg(test)]
            charge_reads: 0,
            #[cfg(test)]
            walk_refused: false,
            #[cfg(feature = "std")]
            made: if limits.memory.is_some() || limits.lazy.is_some() {
                ticks::now()
            } else {
                0
            },
            #[cfg(test)]
            steps: 0,
            #[cfg(test)]
            drops: true,
            #[cfg(test)]
            skips: true,
        }
    }

    /// The vectors for the next document: emptied, which drops every value, frame, slot and fork
    /// point this run left, whether it ended, stopped, refused or failed.
    fn into_spare(self) -> Spare<V> {
        Spare {
            data: keep(self.data.data),
            frames: keep(self.frames.data),
            slots: keep(self.slots),
            forks: keep(self.forks),
            regs: keep(self.regs),
            scratch: keep(self.scratch),
            sampler: self.sampler,
        }
    }

    /// A check point of the memory bound (#8064), counting down to a read of the clock
    /// ([`Sampler`]). Asked at every append and store, after every leaf, and after an operator or
    /// `setpath` that builds a container or a string: wherever the run can come to hold more. A
    /// call is none: it holds nothing new but its frame and slots, whose stacks are read at each
    /// growth ([`Vm::growth_fits`]), and a loop of calls that builds nothing pays for no check
    /// point. Cannot underflow: the count is reset before it reaches zero.
    #[inline(always)]
    fn check_memory(&mut self) -> Result<(), Raise> {
        if self.sampler.left <= 1 {
            return self.tick();
        }
        self.sampler.left -= 1;
        Ok(())
    }

    /// The check point at the end of a leaf: [`Vm::check_heap`] for what it built, or a plain
    /// check point when that is a number, a boolean or `null`.
    #[inline(always)]
    fn check_leaf(&mut self, v: &OwnedValue) -> Result<(), Raise> {
        match v {
            OwnedValue::Array(_) | OwnedValue::Object(_) | OwnedValue::String(_) => {
                self.check_heap(v)
            }
            _ => self.check_memory(),
        }
    }

    /// The check point for `v`, a value an operator or `setpath` just built: [`Vm::check_heap`]
    /// when it can hold heap of its own. A number, a boolean or `null` is no check point, so
    /// arithmetic in a loop costs nothing more.
    #[inline(always)]
    fn check_built(&mut self, v: &OwnedValue) -> Result<(), Raise> {
        match v {
            OwnedValue::Array(_) | OwnedValue::Object(_) | OwnedValue::String(_) => {
                self.check_heap(v)
            }
            _ => Ok(()),
        }
    }

    /// A check point for `v`, a container or a string just built: it counts as one check point
    /// and one more for every 4 KiB it is estimated to hold, and its estimate adds to the bytes
    /// built since the last sample. Out of line, so the estimate does not weigh on the
    /// interpreter loop's registers.
    #[inline(never)]
    fn check_heap(&mut self, v: &OwnedValue) -> Result<(), Raise> {
        let bytes = estimate(v);
        if bytes == 0 {
            return self.check_memory();
        }
        self.sampler.built = self.sampler.built.saturating_add(bytes);
        let weight = u32::try_from(bytes >> 12)
            .unwrap_or(u32::MAX)
            .saturating_add(1);
        if self.sampler.left <= weight {
            return self.tick();
        }
        self.sampler.left -= weight;
        Ok(())
    }

    /// The clock at the end of a leaf (#8064): sample the process's memory if a
    /// [`SAMPLE_PERIOD`] has passed since the last sample. A leaf is one evaluation of the shipped
    /// evaluator, which can build any amount the estimate cannot see (a middle entry, a value two
    /// levels down), so a run of leaves is sampled every millisecond whatever they build, and what
    /// is left unseen is what one leaf builds within its own evaluation and a millisecond's growth.
    ///
    /// The CPU's counter ([`ticks`]) is read first, an instruction, and `Instant` only once it has
    /// advanced by about a millisecond, or every [`LEAF_BACKSTOP`] leaves whatever it says.
    #[inline(always)]
    fn check_clock(&mut self) -> Result<(), Raise> {
        #[cfg(feature = "std")]
        if self.limits.memory.is_some() || self.limits.lazy.is_some() {
            let leaves = self.sampler.leaves.wrapping_sub(1);
            self.sampler.leaves = leaves;
            if leaves == 0 || ticks::now().wrapping_sub(self.sampler.ticked) >= self.sampler.per_ms
            {
                return self.leaf_clock();
            }
        }
        Ok(())
    }

    /// [`Vm::check_clock`] once the counter has advanced by about a millisecond, or at the
    /// backstop: sample if a [`SAMPLE_PERIOD`] has passed by `Instant`. The first leaf of a run
    /// with a probe reads the counter's frequency here, so a process without a probe never does.
    #[cfg(feature = "std")]
    #[cold]
    #[inline(never)]
    fn leaf_clock(&mut self) -> Result<(), Raise> {
        if self.sampler.per_ms == u64::MAX {
            self.sampler.per_ms = ticks::per_millisecond();
        }
        self.sampler.leaves = LEAF_BACKSTOP;
        self.sampler.ticked = ticks::now();
        #[cfg(test)]
        {
            self.sampler.leaf_clocks += 1;
        }
        let clock = std::time::Instant::now();
        let first = self.sampler.at.is_none() && self.since_made();
        match self.sampler.at {
            // The first read of the clock samples if the run has lasted a period since its
            // machine was made (a first leaf that built much), and otherwise starts the clock, so
            // a run shorter than that samples nothing.
            None if first => {
                self.sampler.at = Some(clock);
                self.sampler.left = CLOCK_EVERY;
                return self.sample_due();
            }
            None => self.sampler.at = Some(clock),
            Some(at) if clock.duration_since(at) >= SAMPLE_PERIOD => {
                self.sampler.at = Some(clock);
                self.sampler.left = CLOCK_EVERY;
                return self.sample_due();
            }
            Some(_) => {}
        }
        Ok(())
    }

    /// The clock's turn: sample the process's memory if a [`SAMPLE_PERIOD`] has passed since the
    /// last sample (at the run's first read of the clock, since its machine was made), or if what
    /// was built since may have spent half the room it left, or, while the probe is not made yet,
    /// more than [`PENDING_BUILT`]. Without a probe no check point does anything more: the count is
    /// set as far off as it goes.
    #[cold]
    #[inline(never)]
    fn tick(&mut self) -> Result<(), Raise> {
        if self.limits.memory.is_none() && self.limits.lazy.is_none() {
            self.sampler.left = u32::MAX;
            return Ok(());
        }
        self.sampler.left = CLOCK_EVERY;
        let built = self.sampler.built;
        let due = match self.limits.memory {
            Some(probe) => built >= probe.limit.saturating_sub(self.sampler.last) / 2,
            None => built >= PENDING_BUILT,
        };
        #[cfg(feature = "std")]
        let due = {
            let clock = std::time::Instant::now();
            let due = match self.sampler.at {
                None => {
                    self.sampler.at = Some(clock);
                    due || self.since_made()
                }
                Some(at) => due || clock.duration_since(at) >= SAMPLE_PERIOD,
            };
            if due {
                self.sampler.at = Some(clock);
            }
            due
        };
        if !due {
            return Ok(());
        }
        self.sample_due()
    }

    /// Whether the CPU's counter has advanced by about a [`SAMPLE_PERIOD`] since the machine was
    /// made ([`Vm::made`]): the first read of the clock is then due a sample. Reads the counter's
    /// frequency if no leaf has yet.
    #[cfg(feature = "std")]
    fn since_made(&mut self) -> bool {
        if self.sampler.per_ms == u64::MAX {
            self.sampler.per_ms = ticks::per_millisecond();
        }
        ticks::now().wrapping_sub(self.made) >= self.sampler.per_ms
    }

    /// Make the probe if it is pending ([`Limits::lazy`]): `true` when the run then has one. A
    /// source that makes none leaves the run without, and the output bound stands.
    #[cold]
    #[inline(never)]
    fn resolve_probe(&mut self) -> bool {
        if let Some(make) = self
            .limits
            .lazy
            .take()
            .filter(|_| self.limits.memory.is_none())
        {
            // A leaf's meter may have made it already (#8381); one made here is the meter's too,
            // so the source is asked once.
            let mut meter = self.it.meter.get();
            self.limits.memory = match meter.as_mut() {
                Some(meter) if meter.lazy.is_none() => meter.probe,
                Some(meter) => {
                    meter.lazy = None;
                    meter.probe = make();
                    meter.probe
                }
                None => make(),
            };
            if meter.is_some() {
                self.it.meter.set(meter.filter(|m| m.probe.is_some()));
            }
            if self.limits.memory.is_none() {
                self.sampler.left = u32::MAX;
            }
        }
        self.limits.memory.is_some()
    }

    /// A sample that is due: made after the probe, if that is pending.
    fn sample_due(&mut self) -> Result<(), Raise> {
        if !self.resolve_probe() {
            return Ok(());
        }
        self.sample()
    }

    /// Sample the process's memory ([`Vm::reading`]) and refuse the run past the limit.
    #[cold]
    #[inline(never)]
    fn sample(&mut self) -> Result<(), Raise> {
        match (self.reading(), self.limits.memory) {
            (Some(now), Some(probe)) if now > probe.limit => Err(memory_refusal()),
            _ => Ok(()),
        }
    }

    /// Read the process's memory and restart the byte count from the reading. A failed read is
    /// counted, and after [`PROBE_FAILURES`] in a row the probe is given up, so the run falls back
    /// to the shipped output bound rather than running on unbounded. The clock is the caller's:
    /// [`Vm::tick`] and [`Vm::leaf_clock`] restart it, a growth's read leaves it, so a loop that
    /// grows a small accumulator at every round pays for no clock read.
    #[cold]
    #[inline(never)]
    fn reading(&mut self) -> Option<usize> {
        let probe = self.limits.memory?;
        let Some(now) = (probe.sample)() else {
            self.sampler.failures = self.sampler.failures.saturating_add(1);
            if self.sampler.failures >= PROBE_FAILURES {
                self.limits.memory = None;
                self.limits.lazy = None;
                self.sampler.left = u32::MAX;
                // The leaves give it up with the run (#8381).
                self.it.meter.set(None);
                self.it.meter_due.set(u64::MAX);
            }
            return None;
        };
        self.sampler.failures = 0;
        self.sampler.built = 0;
        self.sampler.last = now;
        #[cfg(feature = "std")]
        {
            self.sampler.read = ticks::now();
            self.sampler.skipped = 0;
        }
        Some(now)
    }

    /// Whether a growth that may take `held` bytes more is let through on the last sample, without
    /// reading another (#8282): the sample was read under a period of the CPU's counter ago
    /// ([`ticks::per_millisecond`]: a millisecond on ARM64, read from `cntfrq_el0`; a million ticks
    /// on x86_64, a millisecond at 1 GHz and less above it, a quarter of one at 4 GHz; no window
    /// elsewhere, where every growth reads), fewer than [`GROWTH_BACKSTOP`] growths ago, and
    /// `held`, with what was built and grown since, fits in half the room it left. That is the
    /// rule a check point samples by ([`Vm::tick`]), so a growth sees what a check point would:
    /// the memory at most a millisecond ago and every byte estimated since. A growth reads once
    /// `held` with what was built since reaches half the room; a smaller one goes by the sample
    /// however near the limit the sample was. What it lets through counts as built, bringing the
    /// next sample forward. On ARM64 the window trusts `cntfrq_el0`; if firmware misreports it,
    /// [`GROWTH_BACKSTOP`] still bounds the growths one sample lets through.
    ///
    /// Before it a growth read the process's memory every time: three reads a record on NDJSON
    /// and one per container collected on a walk of a document, each a system call
    /// (`/proc/self/statm`, `proc_pid_rusage`), which cost the machine up to half a second of
    /// system time per 15 MB on WSL2.
    #[inline]
    fn fits_last_sample(&mut self, held: usize, limit: usize) -> bool {
        #[cfg(test)]
        if !self.skips {
            return false;
        }
        #[cfg(feature = "std")]
        {
            let sampler = &mut self.sampler;
            if sampler.last == 0 || sampler.skipped >= GROWTH_BACKSTOP {
                return false;
            }
            if sampler.per_ms == u64::MAX {
                sampler.per_ms = ticks::per_millisecond();
            }
            if ticks::now().wrapping_sub(sampler.read) >= sampler.per_ms {
                return false;
            }
            let built = sampler.built.saturating_add(held);
            if built >= limit.saturating_sub(sampler.last) / 2 {
                return false;
            }
            sampler.built = built;
            sampler.skipped += 1;
            true
        }
        #[cfg(not(feature = "std"))]
        {
            let _ = (held, limit);
            false
        }
    }

    /// The bytes the control stacks' blocks hold past what the run has filled: what they can come
    /// to hold without a growth, and so without a reading ([`Vm::growth_fits`]).
    fn unfilled(&self) -> usize {
        fn room<T>(v: &Vec<T>) -> usize {
            (v.capacity() - v.len()).saturating_mul(core::mem::size_of::<T>())
        }
        room(&self.data.data)
            .saturating_add(room(&self.frames.data))
            .saturating_add(room(&self.slots))
            .saturating_add(room(&self.forks))
            .saturating_add(room(&self.regs))
    }

    /// The bytes the control state holds, for [`BUDGET`]: the stacks, slots and fork points by
    /// the capacity this run has grown them to ([`grow`]).
    fn bytes(&self) -> usize {
        self.data.cap * core::mem::size_of::<Block<V>>()
            + self.frames.cap * core::mem::size_of::<Block<FrameRec>>()
            + self.slots_cap * core::mem::size_of::<Slot<V>>()
            + self.forks_cap * core::mem::size_of::<Fork<V>>()
            + self.regs_cap * core::mem::size_of::<Reg>()
    }

    /// Push onto the data stack, growing it within the budget.
    #[inline(always)]
    fn push(&mut self, value: V) -> Result<(), Raise> {
        if !self.data.has_room() {
            self.grow_data()?;
        }
        self.data.push(value);
        Ok(())
    }

    /// Replace the top value of the data stack in place when it sits above the fork watermark at
    /// the top of the vector (zero capacity check, zero push/pop, inline scalar drop), falling
    /// back to `drop_top` + `push` when a fork point protects it (#8349).
    #[inline(always)]
    fn replace_top(&mut self, value: V) -> Result<(), Raise> {
        let i = self.data.index as usize;
        if self.data.top_free() && i + 1 == self.data.data.len() {
            let old = core::mem::replace(&mut self.data.data[i].value, value);
            old.drop_fast();
            return Ok(());
        }
        self.data.drop_top();
        self.push(value)
    }

    /// [`Vm::push`] of an owned value.
    #[inline(always)]
    fn push_owned(&mut self, value: OwnedValue) -> Result<(), Raise> {
        self.push(V::owned(value))
    }

    /// Pop the top value as an owned value, promoting a node ([`Vm::promote`]).
    #[inline(always)]
    fn pop_owned(&mut self) -> Result<OwnedValue, Raise> {
        let v = self.data.pop();
        self.promote(v)
    }

    /// The node `v` is, while the run reads its document through the index: once the run has
    /// materialized the root ([`DocNodes::whole`]), a node is read as its owned value instead.
    #[inline]
    fn doc_node(&self, v: &V) -> Result<Option<usize>, Raise> {
        if !V::DOC {
            return Ok(None);
        }
        match v.node() {
            Some(node) if !self.switched()? => Ok(Some(node)),
            _ => Ok(None),
        }
    }

    /// Whether the run has materialized its document's root ([`DocNodes::whole`]). A run that
    /// has output nothing, of a program with no effect ([`compile::Code::effects`]), stops there
    /// instead, to be run again over the materialized document on the machine over owned values
    /// ([`run_over`]): what it has read costs nothing more, and the rest runs as the
    /// materializing machine runs it.
    #[inline]
    fn switched(&self) -> Result<bool, Raise> {
        if self.code.extensions || !self.doc.is_some_and(DocNodes::whole) {
            return Ok(false);
        }
        self.switched_whole()
    }

    /// [`Self::switched`] once the root is materialized: stop to run again, or go on reading
    /// nodes as their values.
    #[cold]
    #[inline(never)]
    fn switched_whole(&self) -> Result<bool, Raise> {
        if !self.emitted && !self.code.effects {
            self.restart.set(true);
            return Err(Raise::Stop);
        }
        Ok(true)
    }

    /// `v` as an owned value: a node of the document is materialized, as the document's tree
    /// would have held it (#7977 step 9). On a run over an owned input this is `v` itself.
    #[inline(always)]
    fn promote(&self, v: V) -> Result<OwnedValue, Raise> {
        if V::DOC {
            if let Some(node) = v.node() {
                return self.node_owned(node);
            }
        }
        Ok(v.owned_value())
    }

    /// A node's owned value: the value a run that materialized its document would have read there,
    /// shared with every earlier materialization of the node or of a node around it during the run
    /// ([`DocNodes::begin`]), so the run holds at most one materialization of the document.
    #[cold]
    #[inline(never)]
    fn node_owned(&self, node: usize) -> Result<OwnedValue, Raise> {
        if self.code.keeps_nodes {
            // yq mode (#7977 step 10): the shipped route keeps a node a node where the machine
            // would hold its owned value, and reads it otherwise there (its tag, its YAML text,
            // the wording of an error about it). The run stops, and the document goes back to
            // the shipped route ([`run_over`]'s `restart`); with no effect in the program and
            // its outputs held until the end, nothing of the run is seen.
            self.restart.set(true);
            return Err(Raise::Stop);
        }
        let Some(doc) = self.doc else {
            // patchcov: coverage tolerate-line reason="unreachable: only a run over a document holds a node"
            return Err(unsupported("a node without its document"));
        };
        // Its identities are not promoted: a run over a document runs no path form, the one reader
        // of them, and promoting them would write, and so copy, the shared value.
        self.copied.set(true);
        doc.owned(node).map_err(raise_eval)
    }

    /// [`Self::promote`] of a value the caller only reads (#8332): a comparison's operand, or an
    /// operand of arithmetic whose answer is a new number. Its node is not noted as copied
    /// ([`Self::copied`]), as nothing of it reaches an output.
    #[inline]
    fn promote_read(&self, v: V) -> Result<OwnedValue, Raise> {
        let was = self.copied.get();
        let owned = self.promote(v);
        self.copied.set(was);
        owned
    }

    /// [`Self::pop_owned`] of a value the caller only reads ([`Self::promote_read`]).
    #[inline]
    fn pop_read(&mut self) -> Result<OwnedValue, Raise> {
        let v = self.data.pop();
        self.promote_read(v)
    }

    /// The raise of `e`, an error a read of the document raised.
    fn doc_raise(e: EvalError) -> Raise {
        raise_eval(e)
    }

    /// [`Self::doc_raise`] of the escape a leaf over a node ended with.
    fn doc_control(end: Control) -> Raise {
        match end {
            Control::Error(e) => Self::doc_raise(e),
            other => control_raise(other),
        }
    }

    /// jq's truthiness of `v`: a node that is a container is true without being read.
    #[inline(always)]
    fn truthy(&self, v: &V) -> Result<bool, Raise> {
        match v.as_owned() {
            Some(v) => Ok(truthy(v)),
            None => self.node_truthy(v),
        }
    }

    #[cold]
    #[inline(never)]
    fn node_truthy(&self, v: &V) -> Result<bool, Raise> {
        let Some(node) = v.node() else {
            // patchcov: coverage tolerate-line reason="unreachable: the caller asks only of a node"
            return Ok(true);
        };
        match self.doc {
            // A scalar decoded, not promoted: a jump keeps nothing of what it tests (#8288).
            Some(doc) if !doc.whole() => doc.truthy(node).map_err(Self::doc_raise),
            _ => {
                let was = self.copied.get();
                let owned = self.node_owned(node);
                // Read for its truthiness only ([`Self::promote_read`]).
                self.copied.set(was);
                Ok(truthy(&owned?))
            }
        }
    }

    /// jq's type-kind bit of the document node on top of the data stack ([`Insn::IsType`], #8643).
    #[inline]
    fn node_type_bit(&self) -> Result<u8, Raise> {
        let Some(node) = self.data.top().node() else {
            // patchcov: coverage tolerate-line reason="unreachable: the caller asks only of a node"
            return Ok(0);
        };
        let Some(doc) = self.doc else {
            // patchcov: coverage tolerate-line reason="unreachable: only a run over a document holds a node"
            return Err(unsupported("a node without its document"));
        };
        if doc.whole() {
            let was = self.copied.get();
            let owned = self.node_owned(node);
            // Read for its type name only ([`Self::promote_read`]).
            self.copied.set(was);
            Ok(compile::kind_bit(&owned?))
        } else {
            doc.type_bit(node).map_err(|e| self.doc_raise(e))
        }
    }

    #[cold]
    #[inline(never)]
    fn grow_data(&mut self) -> Result<(), Raise> {
        if !self.growth_fits(bytes_of(&self.data.data), false) {
            return Err(self.current_def());
        }
        let used = self.bytes();
        grow(
            &mut self.data.data,
            &mut self.data.cap,
            used,
            self.limits.bytes,
        )
        .map_err(|()| self.current_def())?;
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn grow_frames(&mut self) -> Result<(), ()> {
        if !self.growth_fits(bytes_of(&self.frames.data), false) {
            return Err(());
        }
        let used = self.bytes();
        grow(
            &mut self.frames.data,
            &mut self.frames.cap,
            used,
            self.limits.bytes,
        )
        .map(|_| ())
    }

    #[cold]
    #[inline(never)]
    fn grow_slots(&mut self, room: usize) -> Result<(), ()> {
        while self.slots_cap - self.slots.len() < room {
            if !self.growth_fits(bytes_of(&self.slots), false) {
                return Err(());
            }
            let used = self.bytes();
            grow(
                &mut self.slots,
                &mut self.slots_cap,
                used,
                self.limits.bytes,
            )?;
        }
        Ok(())
    }

    /// Grow the frame stack and the slots, within the budget, so that a call's frame and its
    /// `nslots` slots fit without growing either: the budget check of a call. Whether they fit.
    #[inline(always)]
    fn room_for_call(&mut self, nslots: usize) -> bool {
        (self.frames.has_room() || self.grow_frames().is_ok())
            && (self.slots_cap - self.slots.len() >= nslots || self.grow_slots(nslots).is_ok())
    }

    /// Push a slot, growing the slots within the budget.
    #[inline(always)]
    fn push_slot(&mut self, slot: Slot<V>) -> Result<(), Raise> {
        if self.slots.len() == self.slots_cap && self.grow_slots(1).is_err() {
            return Err(self.current_def());
        }
        self.slots.push(slot);
        Ok(())
    }

    /// `APPEND` into the accumulator in slot `at`, growing it fallibly.
    #[inline(always)]
    fn append(&mut self, at: usize, value: OwnedValue) -> Result<(), Raise> {
        self.check_memory()?;
        let Slot::Acc(items) = &mut self.slots[at] else {
            return Ok(());
        };
        if items.len() < items.capacity() {
            items.push(value);
            return Ok(());
        }
        let old = bytes_of(items);
        if !self.growth_fits(old, true) {
            return Err(self.current_def());
        }
        let Slot::Acc(items) = &mut self.slots[at] else {
            return Ok(());
        };
        if reserve(items).is_err() {
            return Err(self.current_def());
        }
        items.push(value);
        Ok(())
    }

    /// `APPEND`'s charge (#8241), in code that tracks paths: the value on top of the data stack,
    /// which the collector in slot `at` is about to take, when it is an array of more than
    /// [`FREE_ENTRIES`] entries ([`Vm::charge_collected`]).
    #[inline(always)]
    fn charge_top(&mut self, at: usize) -> Result<(), Raise> {
        if let Some(OwnedValue::Array(items)) = self.data.top().as_owned() {
            if items.len() > FREE_ENTRIES {
                return self.charge_collected(at);
            }
        }
        Ok(())
    }

    /// Charge the array on top of the data stack, of more than [`FREE_ENTRIES`] entries, which
    /// the collector in slot `at` takes in code that tracks paths, to [`Limits::collected`]
    /// (#8241), or refuse it as past the memory limit ([`memory_refusal`]).
    ///
    /// A path walk with no end (`[path(recurse(.a))]`) outputs paths a key longer each time, so
    /// its collector holds O(n²) keys after n outputs, which the byte budget never sees and the
    /// memory limit sees only at half the machine's memory. Charged here, it is refused at about
    /// 2.2 GB, where the shipped `recurse` refuses the same walk (`recurse: maximum nodes
    /// exceeded`); jq 1.7.1 runs until its allocation fails. Only the entries past the 64th count,
    /// so a collector of the paths of a real document is charged nothing, whatever their number.
    ///
    /// Read before `APPEND` pops it: an array that no other value shares is new to the collector,
    /// whether the pop moves it or copies it out of a block a fork point protects (a `?`, a `try`
    /// or a label around the walk, whose copy goes with the fork point). One another value
    /// shares (a variable's) holds nothing new and is not charged, nor is the array charged last,
    /// taken again. The bound is on what the open collectors hold together ([`Vm::charges`]).
    #[cold]
    #[inline(never)]
    fn charge_collected(&mut self, at: usize) -> Result<(), Raise> {
        let Some(OwnedValue::Array(items)) = self.data.top().as_owned() else {
            return Ok(());
        };
        let id = (items.as_ptr() as usize, items.len());
        // Shared only with [`Vm::charge_walk`]'s sample of it, the array is new to the collector.
        let sampled = id == self.last_sample && items.handles() == 2;
        if (items.is_shared() && !sampled) || id == self.last_charged {
            return Ok(());
        }
        self.last_charged = id;
        let charge = items.len() - FREE_ENTRIES;
        #[cfg(test)]
        {
            self.charge_reads += 1;
        }
        match self.charges.last_mut() {
            Some((slot, held)) if *slot == at => *held = held.saturating_add(charge),
            _ => {
                if self.charges.try_reserve(1).is_err() {
                    return Err(memory_refusal());
                }
                self.charges.push((at, charge));
            }
        }
        self.collected = self.collected.saturating_add(charge);
        if self.collected > self.limits.collected {
            return Err(memory_refusal());
        }
        Ok(())
    }

    /// Drop the charge of the collector in slot `at`, which hands its array on (`LOAD_ACC`) or is
    /// left by an error, a `?` or a `break` ([`Vm::backtrack`]), if it was charged: it is then the
    /// innermost open collector charged, the top of [`Vm::charges`].
    #[cold]
    #[inline(never)]
    fn drop_charge(&mut self, at: usize) {
        #[cfg(test)]
        {
            self.charge_reads += 1;
        }
        if let Some(&(slot, held)) = self.charges.last() {
            if slot == at {
                self.charges.pop();
                self.collected = self.collected.saturating_sub(held);
            }
        }
    }

    /// Whether the process has room, under [`Limits::memory`]'s limit, for a vector of `old`
    /// bytes to grow: doubling adds `old` bytes of new capacity (which an allocator that copies
    /// holds beside the old block, and which a collector's appends then fill, #8064, #8567). Asked
    /// of every growth of a stack or an accumulator, which can move the process's memory by more
    /// than any one check point does: it reads the memory unless the last sample is recent and
    /// leaves room for the growth by the check points' own rule ([`Vm::fits_last_sample`], #8282).
    /// An accumulator's refusal is the memory bound's (`memory`), with its wording; a control
    /// stack's is a deep recursion's, with the recursion wording, as past the control-state
    /// budget, unless the process was past the limit before the stack grew.
    #[cold]
    #[inline(never)]
    fn growth_fits(&mut self, old: usize, memory: bool) -> bool {
        if self.limits.memory.is_none() && (self.limits.lazy.is_none() || old < PENDING_BUILT) {
            return true;
        }
        if !self.resolve_probe() {
            return true;
        }
        let Some(probe) = self.limits.memory else {
            return true;
        };
        // A control stack's new block is filled as the run deepens, with no check point between
        // (a call is none), and so are the room the other stacks have left: a stack's growth is
        // let through only while the whole new block, twice the old, and that room fit. An
        // accumulator's is filled by appends, each a check point.
        let held = if memory {
            old
        } else {
            old.saturating_mul(2).saturating_add(self.unfilled())
        };
        if self.fits_last_sample(held, probe.limit) {
            return true;
        }
        let Some(now) = self.reading() else {
            return true;
        };
        if now.saturating_add(held) <= probe.limit {
            return true;
        }
        // A stack's growth is a deep recursion's only when its own old block is what does not
        // fit; a process already past the limit (a large input, say) is the memory bound's.
        self.memory_over = memory || now > probe.limit;
        false
    }

    #[cold]
    #[inline(never)]
    fn grow_forks(&mut self) -> Result<(), Raise> {
        if !self.growth_fits(bytes_of(&self.forks), false) {
            return Err(self.current_def());
        }
        let used = self.bytes();
        grow(
            &mut self.forks,
            &mut self.forks_cap,
            used,
            self.limits.bytes,
        )
        .map_err(|()| self.current_def())?;
        if self.code.tracks {
            // The registers the fork points save grow with them, within the same budget.
            if !self.growth_fits(bytes_of(&self.regs), false) {
                return Err(self.current_def());
            }
            while self.regs_cap < self.forks_cap {
                let used = self.bytes();
                grow(&mut self.regs, &mut self.regs_cap, used, self.limits.bytes)
                    .map_err(|()| self.current_def())?;
            }
        }
        Ok(())
    }

    /// The refusal of a loop that started at `entry` past [`Limits::rounds`]: a prelude loop's
    /// own wording (`until: maximum iterations exceeded`), or the recursion wording naming the
    /// definition (the innermost user definition when the loop is another prelude one's).
    #[cold]
    #[inline(never)]
    fn loop_refusal(&self, entry: u32) -> Raise {
        let func = &self.code.funcs[entry as usize];
        match func.loop_name {
            Some(name) => Raise::Fatal(iterations_refusal(name)),
            None if func.prelude || func.name.is_empty() => self.current_def(),
            None => refusal(&func.name, func.arity),
        }
    }

    /// Whether the `repeat` starting now is eager, as the shipped evaluators tell it: the nearest
    /// consumer that can bound it is a `[...]`, a `reduce` or a `last`, which take every output,
    /// rather than one of the prelude's labels (`first`, `limit`, `nth`), which can stop it, or
    /// the run's own output. The shipped evaluators stop an eager `repeat` after
    /// `MAX_REPEAT_ROUNDS` rounds and `REPEAT_WIDTH_BUDGET` outputs, and run any other
    /// unbounded (#2014).
    ///
    /// A label consumes the `repeat` only while the `repeat` runs inside its body. One whose
    /// body has already output (`first(1) | repeat(1)`) left a `TRY_END` fork point above its
    /// own, so the walk pairs each `TRY_END` with the `try` or label below it and passes both.
    fn repeat_is_eager(&self) -> bool {
        let mut ended = 0usize;
        for fork in self.forks.iter().rev() {
            match fork.kind {
                Kind::TryEnd => ended += 1,
                Kind::Try(_) if ended > 0 => ended -= 1,
                Kind::Try(Handler::Label { stops: true, .. }) => return false,
                Kind::Branch(at) if self.code.collects.binary_search(&at).is_ok() => return true,
                _ => {}
            }
        }
        false
    }

    /// The refusal naming the innermost user definition on the call chain (the prelude's are
    /// passed, as the shipped evaluators name the user's `f` in `def f: first(f); f`), or the
    /// shipped unnamed one when none is on it.
    #[cold]
    #[inline(never)]
    fn current_def(&self) -> Raise {
        if self.memory_over {
            return memory_refusal();
        }
        let mut f = self.frames.index;
        while f >= 0 {
            let fr = self.frames.data[f as usize].value;
            let func = &self.code.funcs[fr.func as usize];
            if !func.name.is_empty() && !func.prelude {
                return refusal(&func.name, func.arity);
            }
            f = self.frames.data[f as usize].next as isize;
        }
        Raise::Fatal(shared_arg_depth_refusal())
    }

    /// A fork point resuming `kind`, protecting what the stacks hold now (`stack_save`).
    #[inline(always)]
    fn save(&mut self, kind: Kind<V>) -> Fork<V> {
        Fork {
            kind,
            data: self.data.save(),
            frames: self.frames.save(),
            slots: self.slots.len(),
        }
    }

    /// Push a fork point, or refuse past [`BUDGET`].
    #[inline(always)]
    fn fork(&mut self, kind: Kind<V>) -> Result<(), Raise> {
        if self.forks.len() == self.forks_cap {
            self.grow_forks()?;
        }
        // Built in place: a fork point is large, and is not passed through a call.
        let fork = self.save(kind);
        self.forks.push(fork);
        if self.code.tracks {
            // `stack_save`'s `path_len`, `value_at_path` and `subexp_nest`: the register the
            // fork point restores. `grow_forks` gave `regs` the room.
            self.regs.push(self.reg.clone());
        }
        Ok(())
    }

    /// `frame_get_level`: the frame `level` static links out from the current one.
    #[inline(always)]
    fn frame_at(&self, level: u16) -> isize {
        match level {
            0 => self.frames.index,
            1 => self.frames.data[self.frames.index as usize].value.env as isize,
            _ => self.frame_at_outer(level),
        }
    }

    #[inline(never)]
    fn frame_at_outer(&self, level: u16) -> isize {
        let mut f = self.frames.index;
        for _ in 0..level {
            f = self.frames.data[f as usize].value.env as isize;
        }
        f
    }

    /// The slots watermark: every slot below it belongs to a frame a live fork point can
    /// resume into. Fork points save non-decreasing slot heights, so the top one is the most.
    #[inline(always)]
    fn watermark(&self) -> usize {
        self.forks.last().map_or(0, |f| f.slots)
    }

    /// The index in [`Vm::slots`] of slot `idx` of the frame `level` links out.
    #[inline(always)]
    fn slot_at(&self, level: u16, idx: u16) -> usize {
        let f = self.frame_at(level);
        self.frames.data[f as usize].value.base as usize + idx as usize
    }

    #[inline(always)]
    fn slot(&mut self, level: u16, idx: u16) -> &mut Slot<V> {
        let at = self.slot_at(level, idx);
        &mut self.slots[at]
    }

    /// `LOADV`: a copy of the variable at `(level, idx)`.
    #[inline(always)]
    fn value(&mut self, level: u16, idx: u16) -> V {
        let promote = !self.code.identities;
        match self.slot(level, idx) {
            Slot::Val(v) => v.clone_share(promote),
            _ => V::null(),
        }
    }

    /// `frame_push`, without its slots: the caller pushes those. `counts` are the loop's so far,
    /// and `exit` the frame its `RET` returns into when it is not the one below.
    #[inline(always)]
    fn push_frame(
        &mut self,
        func: u32,
        env: isize,
        (ret, exit): (u32, i32),
        counts: Counts,
    ) -> Result<(), Raise> {
        if !self.frames.has_room() && self.grow_frames().is_err() {
            return Err(self.current_def());
        }
        let base = self.slots.len() as u32;
        self.frames.push(FrameRec {
            func,
            counts,
            ret,
            exit,
            env: env as i32,
            base,
        });
        Ok(())
    }

    /// `frame_pop`: back to the frame the top one returns into, freeing what no fork point
    /// protects. A frame with an `exit` returns past the frames between, which are freed too.
    #[inline(always)]
    fn pop_frame(&mut self) -> FrameRec {
        let i = self.frames.index as usize;
        let free = self.frames.top_free();
        let fr = self.frames.data[i].value;
        if fr.exit < 0 {
            self.frames.index = self.frames.data[i].next as isize;
            if free {
                truncate_slots_fast(&mut self.slots, fr.base as usize);
                self.frames.data.truncate(i);
            }
        } else {
            self.frames.index = fr.exit as isize;
            if free {
                // Every block above the target and the watermark is unreachable, and the
                // first of them holds the lowest slots of the frames being dropped.
                let keep = (self.frames.index.max(self.frames.limit) + 1) as usize;
                if keep < self.frames.data.len() {
                    truncate_slots_fast(
                        &mut self.slots,
                        self.frames.data[keep].value.base as usize,
                    );
                    self.frames.data.truncate(keep);
                }
            }
        }
        fr
    }

    /// Where a frame that takes over from the top one (a tail call's callee) returns into: the
    /// top one's own `exit`, or (`-1`) the frame below it, which is below the callee too.
    #[inline(always)]
    fn exit_of_top(&self) -> i32 {
        self.frames.data[self.frames.index as usize].value.exit
    }

    /// The dispatch loop (`jq_next`): run from the main function's entry until no fork point is
    /// left, an error reaches the top, or the consumer stops.
    fn exec(&mut self, input: V, on_value: &mut dyn FnMut(V) -> bool) -> R {
        // The leaves' meter for this run (#8381), and the one an enclosing run had, put back at
        // the end.
        let meter = LeafMeter::of(
            &self.limits,
            #[cfg(feature = "std")]
            self.made,
        );
        let outer = self.it.meter.replace(meter);
        let due = self
            .it
            .meter_due
            .replace(if meter.is_some() { 0 } else { u64::MAX });
        let result = self.exec_loop(input, on_value);
        self.it.meter.set(outer);
        self.it.meter_due.set(due);
        result
    }

    /// [`Vm::exec`]'s loop.
    #[inline(always)]
    fn exec_loop(&mut self, input: V, on_value: &mut dyn FnMut(V) -> bool) -> R {
        let code = self.code;
        let main = &code.funcs[code.main as usize];
        self.push_frame(code.main, -1, (NO_RET, -1), Counts::fresh(code.main))?;
        for id in 0..code.outer_labels {
            self.push_slot(Slot::Val(V::owned(OwnedValue::Int(i64::from(id)))))?;
        }
        for _ in code.outer_labels..main.nslots {
            self.push_slot(Slot::Val(V::null()))?;
        }
        self.push(input)?;
        let mut pc = main.entry;
        loop {
            #[cfg(test)]
            {
                self.steps += 1;
            }
            let flow = match self.step(pc, on_value) {
                Ok(flow) => flow,
                Err(raise) => match self.backtrack(Some(raise))? {
                    Some(at) => {
                        pc = at;
                        continue;
                    }
                    None => return Ok(()),
                },
            };
            pc = match flow {
                Flow::Next(at) => at,
                Flow::Back => match self.backtrack(None)? {
                    Some(at) => at,
                    None => return Ok(()),
                },
                Flow::Stop => return Err(Raise::Stop),
            };
        }
    }

    /// Run the instruction at `pc`. An `Err` is a raise, which [`Vm::backtrack`] unwinds.
    ///
    /// Marked `#[inline(always)]` into [`Vm::exec_loop`] with the heavier/less-frequent arms
    /// outlined into `#[inline(never)]` helpers so hot instructions dispatch without a call or
    /// `Result<Flow, Raise>` stack traffic (#8349).
    #[inline(always)]
    fn step(&mut self, pc: usize, on_value: &mut dyn FnMut(V) -> bool) -> Result<Flow, Raise> {
        let code = self.code;
        let next = Flow::Next(pc + 1);
        #[cfg(test)]
        EXECUTED.with(|seen| {
            seen.borrow_mut()
                .insert(compile::insn_name(&code.insns[pc]))
        });
        match &code.insns[pc] {
            Insn::Dup => {
                let i = self.data.index as usize;
                if self.data.top_free() {
                    let v = self.data.data[i].value.clone_share(!code.identities);
                    self.push(v)?;
                } else {
                    // A fork point protects block `i`; push both copies above the watermark so a
                    // later `DupN` (e.g. `reduce`) cannot overwrite the protected block with `null`.
                    let v = self.data.pop();
                    self.push(v.clone_fast())?;
                    self.push(v)?;
                }
            }
            Insn::DupN => {
                let v = self.data.pop_n();
                self.push(v.clone_fast())?;
                self.push(v)?;
            }
            Insn::Pop => {
                self.data.drop_top();
            }
            Insn::Swap => {
                let a_idx = self.data.index as usize;
                let b_idx = self.data.data[a_idx].next as isize;
                if self.data.index > self.data.limit && b_idx > self.data.limit {
                    let (lo, hi) = self.data.data.split_at_mut(a_idx);
                    core::mem::swap(&mut lo[b_idx as usize].value, &mut hi[0].value);
                } else {
                    let a = self.data.pop();
                    let b = self.data.pop();
                    self.push(a)?;
                    self.push(b)?;
                }
            }
            Insn::Const(k) => {
                self.replace_top(V::owned(code.consts[*k as usize].clone_fast()))?;
            }
            Insn::Leaf(k) => return self.leaf(*k, pc),
            Insn::Each(opt) => return self.step_each(*opt, pc),
            Insn::Range => return self.step_range(pc),
            // The input builtins (#7977 step 7) read the queue the CLI seeded through the reads
            // the shipped evaluators make, so the machine reads what they would, in jq's order.
            Insn::Input => self.step_input()?,
            Insn::Inputs => {
                self.data.drop_top();
                return self.next_input(pc + 1);
            }
            Insn::InputLineNumber => {
                self.replace_top(V::owned(OwnedValue::Int(
                    super::super::eval::input_line_number(),
                )))?;
            }
            Insn::Fork(t) => self.fork(Kind::Branch(*t))?,
            Insn::Jump(t) => return Ok(Flow::Next(*t)),
            Insn::JumpF(t) => {
                let b = self.truthy(self.data.top())?;
                self.data.drop_top();
                if !b {
                    return Ok(Flow::Next(*t));
                }
            }
            Insn::JumpIfSet(s, t) => {
                // A flag `SetSlot` wrote: an owned boolean.
                if matches!(self.slot(0, *s), Slot::Val(v) if v.as_owned().is_some_and(truthy)) {
                    return Ok(Flow::Next(*t));
                }
            }
            Insn::Descend(t) => return self.step_descend(*t, pc),
            Insn::Kinds(kinds, t) => match self.data.top().as_owned() {
                Some(v) => {
                    if compile::kind_bit(v) & kinds == 0 {
                        return Ok(Flow::Back);
                    }
                }
                None => return Ok(Flow::Next(*t)),
            },
            Insn::SetSlot(s, b) => set_slot_val(self.slot(0, *s), V::owned(OwnedValue::Bool(*b))),
            Insn::Count(s) => {
                self.data.drop_top();
                let slot = self.slot(0, *s);
                let n = match &*slot {
                    Slot::Val(v) => match v.as_owned() {
                        Some(OwnedValue::Int(n)) => *n,
                        _ => 0,
                    },
                    _ => 0,
                };
                set_slot_val(slot, V::owned(OwnedValue::Int(n.saturating_add(1))));
            }
            Insn::FoldAdd(acc, err) => {
                let acc_at = self.slot_at(0, *acc);
                let err_at = self.slot_at(0, *err);
                if let (Slot::Val(e), Slot::Val(a), Some(ro)) = (
                    &self.slots[err_at],
                    &self.slots[acc_at],
                    self.data.top().as_owned(),
                ) {
                    if matches!(e.as_owned(), Some(OwnedValue::Bool(false))) {
                        if let Some(lo) = a.as_owned() {
                            if let Some(res) = fast_jq_bin(ArithOp::Add, lo, ro) {
                                self.data.drop_top();
                                if let Slot::Val(a) = &mut self.slots[acc_at] {
                                    if let Some(OwnedValue::Int(n)) = a.as_owned_mut() {
                                        *n = res;
                                        return Ok(next);
                                    }
                                }
                                set_slot_val(
                                    &mut self.slots[acc_at],
                                    V::owned(OwnedValue::Int(res)),
                                );
                                return Ok(next);
                            }
                        }
                    }
                }
                let v = self.data.pop();
                self.step_fold_add_slow(acc_at, err_at, v)?;
            }
            Insn::FoldNth(acc, count, k) => {
                if let Slot::Val(v) = self.slot(0, *count) {
                    if let Some(OwnedValue::Int(n)) = v.as_owned_mut() {
                        if *n < 0 {
                            self.data.drop_top();
                        } else if *n < *k {
                            *n += 1;
                            self.data.drop_top();
                        } else {
                            *n = -1;
                            let top = self.data.pop();
                            set_slot_val(self.slot(0, *acc), top);
                            self.check_memory()?;
                        }
                    }
                }
            }
            Insn::FoldLastNth(s, n) => self.step_fold_last_nth(*s, *n as usize)?,
            Insn::LoadLastNth(s, n) => self.step_load_last_nth(*s, *n as usize)?,
            Insn::Backtrack => return Ok(Flow::Back),
            Insn::TryBegin(h) => {
                let handler = h.map_or(Handler::None, Handler::Code);
                self.fork(Kind::Try(handler))?;
            }
            Insn::TryEnd => self.fork(Kind::TryEnd)?,
            Insn::Label(s, stops) => {
                let id = self.it.next_label.get();
                self.it.next_label.set(id + 1);
                set_slot_val(self.slot(0, *s), V::owned(OwnedValue::Int(id as i64)));
                self.fork(Kind::Try(Handler::Label { id, stops: *stops }))?;
            }
            Insn::Break(level, idx) => {
                let id = match self.value(*level, *idx).as_owned() {
                    Some(OwnedValue::Int(id)) => *id as u64,
                    _ => return Err(unsupported("a label slot without a label")),
                };
                return Err(Raise::Break(id));
            }
            Insn::Store(s) => {
                let v = self.data.pop();
                set_slot_val(self.slot(0, *s), v);
                // A binding, or a `reduce`'s or `foreach`'s state, is held from here on.
                self.check_memory()?;
            }
            Insn::StoreN(s) => {
                let v = self.data.pop();
                let at = self.slot_at(0, *s);
                self.fork(Kind::Unbind(at))?;
                set_slot_val(&mut self.slots[at], v);
                self.check_memory()?;
            }
            Insn::DestructureAlt(t) => self.fork(Kind::Alt(*t))?,
            Insn::Load(level, idx) => {
                let v = self.value(*level, *idx);
                self.replace_top(v)?;
            }
            Insn::LoadMove(level, idx) => {
                let v = match self.slot(*level, *idx) {
                    Slot::Val(v) => core::mem::replace(v, V::null()),
                    _ => V::null(),
                };
                self.replace_top(v)?;
            }
            Insn::LoadLast(level, idx) => {
                let at = self.slot_at(*level, *idx);
                let free = at >= self.watermark();
                let promote = !code.identities;
                let v = match &mut self.slots[at] {
                    Slot::Val(v) if free => core::mem::replace(v, V::null()),
                    Slot::Val(v) => v.clone_share(promote),
                    _ => V::null(),
                };
                self.replace_top(v)?;
            }
            Insn::Kill(s) => {
                let at = self.slot_at(0, *s);
                if at >= self.watermark() {
                    set_slot_val(&mut self.slots[at], V::null());
                }
            }
            Insn::NewAcc(s) => {
                let at = self.slot_at(0, *s);
                self.slots[at] = Slot::Acc(Vec::new());
            }
            Insn::Append(s) => {
                let at = self.slot_at(0, *s);
                if self.code.tracks {
                    self.charge_top(at)?;
                }
                let v = self.pop_owned()?;
                self.append(at, v)?;
            }
            Insn::LoadAcc(s) => {
                let at = self.slot_at(0, *s);
                let items = match &mut self.slots[at] {
                    Slot::Acc(items) => core::mem::take(items),
                    _ => Vec::new(),
                };
                if self.collected != 0 {
                    self.drop_charge(at);
                }
                self.replace_top(V::owned(OwnedValue::Array(items.into())))?;
            }
            Insn::Bin(op) => {
                let l = self.data.pop();
                if code.mode == EvalTag::Jq {
                    if let (Some(lo), Some(ro)) = (l.as_owned(), self.data.top().as_owned()) {
                        if let Some(res) = fast_jq_bin(*op, lo, ro) {
                            l.drop_fast();
                            self.replace_top(V::owned(OwnedValue::Int(res)))?;
                            return Ok(next);
                        }
                    }
                }
                self.step_bin_slow(*op, l)?;
            }
            Insn::Cmp(op) => {
                let l = self.data.pop();
                if code.mode == EvalTag::Jq {
                    if let (Some(lo), Some(ro)) = (l.as_owned(), self.data.top().as_owned()) {
                        if let Some(b) = fast_jq_cmp(*op, lo, ro) {
                            l.drop_fast();
                            self.replace_top(V::owned(OwnedValue::Bool(b)))?;
                            return Ok(next);
                        }
                    }
                }
                self.step_cmp_slow(*op, l)?;
            }
            Insn::BinK(op, k) => {
                if code.mode == EvalTag::Jq {
                    let r = &code.consts[*k as usize];
                    if let Some(l) = self.data.top().as_owned() {
                        if let Some(res) = fast_jq_bin(*op, l, r) {
                            let i = self.data.index as usize;
                            if self.data.top_free() && i + 1 == self.data.data.len() {
                                if let Some(OwnedValue::Int(n)) =
                                    self.data.data[i].value.as_owned_mut()
                                {
                                    *n = res;
                                    return Ok(next);
                                }
                            }
                            self.replace_top(V::owned(OwnedValue::Int(res)))?;
                            return Ok(next);
                        }
                    }
                }
                self.step_bin_k_slow(*op, *k)?;
            }
            Insn::CmpK(op, k) => {
                if code.mode == EvalTag::Jq {
                    let r = &code.consts[*k as usize];
                    if let Some(l) = self.data.top().as_owned() {
                        if let Some(b) = fast_jq_cmp(*op, l, r) {
                            let i = self.data.index as usize;
                            if self.data.top_free() && i + 1 == self.data.data.len() {
                                if let Some(slot @ OwnedValue::Int(_)) =
                                    self.data.data[i].value.as_owned_mut()
                                {
                                    *slot = OwnedValue::Bool(b);
                                    return Ok(next);
                                }
                            }
                            self.replace_top(V::owned(OwnedValue::Bool(b)))?;
                            return Ok(next);
                        }
                    }
                }
                self.step_cmp_k_slow(*op, *k)?;
            }
            Insn::IsType(mask, neg) => {
                let bit = match self.data.top().as_owned() {
                    Some(v) => compile::kind_bit(v),
                    None => self.node_type_bit()?,
                };
                self.replace_top(V::owned(OwnedValue::Bool((bit & *mask != 0) ^ *neg)))?;
            }
            Insn::ToBool => {
                let b = self.truthy(self.data.top())?;
                self.replace_top(V::owned(OwnedValue::Bool(b)))?;
            }
            Insn::Own => {
                let v = self.pop_owned()?;
                self.push_owned(v)?;
            }
            Insn::Ext(op) => return self.step_ext(*op, pc),
            Insn::Not => {
                let b = self.truthy(self.data.top())?;
                self.replace_top(V::owned(OwnedValue::Bool(!b)))?;
            }
            Insn::Negate => self.step_negate()?,
            Insn::Index => self.step_index()?,
            Insn::IndexK(k) => self.step_index_k(*k)?,
            Insn::IndexOpt => return self.step_index_opt(pc),
            Insn::SubexpBegin => self.reg.nest += 1,
            Insn::SubexpEnd => self.reg.nest -= 1,
            Insn::PathBegin(s) => self.path_begin(*s)?,
            Insn::PathEnd(s) => self.path_end(*s)?,
            Insn::Insert => self.step_insert()?,
            Insn::Raise => {
                let v = self.pop_owned()?;
                return Err(Raise::Error(EvalError::from_value(v)));
            }
            Insn::SetPath => self.step_set_path()?,
            Insn::ChainWalk(k, src, at) => return self.step_chain_walk(*k, *src, *at, pc),
            // Only `Compiler::modify` emits it, where no path is tracked.
            Insn::GetPath => self.step_get_path()?,
            Insn::MatchImpl => self.step_match_impl()?,
            Insn::Hook(hook) => self.step_hook(*hook)?,
            Insn::Call {
                callee,
                args,
                tail,
                crossing,
            } => return self.call(pc, *callee, args, *tail, *crossing),
            Insn::TailJump {
                func,
                level,
                nargs,
                crossing,
            } => return self.tail_jump(pc, *func, *level, *nargs, *crossing),
            Insn::Ret => {
                // Outputs are counted in a loop's frames (and charged to an owner's), where a
                // bound can apply; a frame of an ordinary call that is not yet a loop counts none.
                // A loop's round count starts again at a segment (#8060), its segments do not.
                let top = self.frames.index as usize;
                let counts = self.frames.data[top].value.counts;
                if (counts.rounds | counts.segments) != 0 || counts.owner != -1 {
                    self.count_output(top, counts.owner)?;
                }
                let fr = self.pop_frame();
                if fr.ret == NO_RET {
                    let v = self.data.pop();
                    self.emitted = true;
                    return Ok(if on_value(v) { Flow::Back } else { Flow::Stop });
                }
                return Ok(Flow::Next(fr.ret as usize));
            }
        }
        Ok(next)
    }

    #[inline(never)]
    fn step_each(&mut self, opt: bool, pc: usize) -> Result<Flow, Raise> {
        let c = self.data.pop();
        if let Some(node) = self.doc_node(&c)? {
            return self.each_node(node, opt, pc);
        }
        let parent = (V::DOC && self.code.extensions).then(|| c.clone_fast());
        let c = self.promote(c)?;
        if !self.reg.intact(&c) {
            // `path_intact` first, raising under `EACH_OPT` too (#7977 step 8).
            return Err(raise_msg(EvalError::invalid_path_expression_near_iterate(
                &c,
            )));
        }
        if !matches!(c, OwnedValue::Array(_) | OwnedValue::Object(_)) {
            if opt {
                return Ok(Flow::Back);
            }
            return Err(
                match self.it.each(c, Reg::top(), false, &mut |_, _| Ok(())) {
                    Err(raise) => raise,
                    // patchcov: coverage tolerate-line reason="unreachable: non-container iterate always raises"
                    Ok(()) => unsupported("iterate answered"),
                },
            );
        }
        let n = length(&c);
        if n == 0 {
            return Ok(Flow::Back);
        }
        let first = element(&c, 0);
        let key = (self.reg.tracking() || parent.is_some()).then(|| self.element_key(&c, 0));
        if n > 1 {
            self.fork(Kind::Each {
                container: c,
                parent: parent.clone(),
                next: 1,
                resume: pc + 1,
            })?;
        }
        if self.reg.tracking() {
            // `path_append` after `stack_save`, as on a resumption.
            self.track(key.clone().expect("computed above"), first.clone());
        }
        if let Some(parent) = parent {
            self.push(V::step(first, parent, key.expect("computed above")))?;
        } else {
            self.push_owned(first)?;
        }
        Ok(Flow::Next(pc + 1))
    }

    #[inline(never)]
    fn step_range(&mut self, pc: usize) -> Result<Flow, Raise> {
        let max = self.pop_owned()?;
        let start = self.pop_owned()?;
        let (Some(cur), Some(hi)) = (number_f64(&start), number_f64(&max)) else {
            return Err(Raise::Error(EvalError::new("Range bounds must be numeric")));
        };
        if cur >= hi {
            return Ok(Flow::Back);
        }
        if cur + 1.0 < hi || (cur + 1.0).is_nan() || hi.is_nan() {
            self.fork(Kind::Range {
                cur: cur + 1.0,
                max: hi,
                made: 1,
                resume: pc + 1,
            })?;
        }
        if self.reg.tracking() {
            // `RANGE` hands out its start value itself first: a path expression whose
            // start navigated to a number (`path(range(.a; 3))`) answers its path for it
            // (#7977 step 8), as `Interp`'s `range` does.
            self.push_owned(start)?;
        } else {
            self.push_owned(range_start(start, &max))?;
        }
        Ok(Flow::Next(pc + 1))
    }

    #[inline(never)]
    fn step_input(&mut self) -> Result<(), Raise> {
        self.data.drop_top();
        let doc = super::super::eval::read_input().map_err(raise_eval)?;
        let doc = self.read_document(doc)?;
        self.push_owned(doc)
    }

    #[inline(never)]
    fn step_descend(&mut self, t: usize, pc: usize) -> Result<Flow, Raise> {
        if self.reg.tracking() || self.data.top().as_owned().is_none() {
            return Ok(Flow::Next(t));
        }
        let v = self.pop_owned()?;
        if length(&v) > 0 {
            let walk = Box::new(Descent {
                stack: alloc::vec![(v.clone(), 0)],
            });
            self.fork(Kind::Descend {
                walk,
                resume: pc + 1,
            })?;
        }
        self.push_owned(v)?;
        Ok(Flow::Next(pc + 1))
    }

    #[inline(never)]
    fn step_bin_slow(&mut self, op: ArithOp, left: V) -> Result<(), Raise> {
        let code = self.code;
        let was = self.copied.get();
        let left = self.promote(left)?;
        let right = self.pop_owned()?;
        if is_number(&left) && is_number(&right) {
            // Their answer is a new number ([`Self::promote_read`]).
            self.copied.set(was);
        }
        let val = if code.mode == EvalTag::Jq && op == ArithOp::Add && !code.identities {
            match (left, right) {
                (OwnedValue::String(mut lhs), OwnedValue::String(rhs)) => {
                    let out = if !lhs.is_aliased() {
                        lhs.push_str(&rhs);
                        OwnedValue::String(lhs)
                    } else {
                        let mut joined = String::with_capacity(lhs.len().saturating_add(rhs.len()));
                        joined.push_str(&lhs);
                        joined.push_str(&rhs);
                        OwnedValue::String(joined.into())
                    };
                    self.check_heap(&out)?;
                    return self.push_owned(out);
                }
                (left, right) => if adds_owned(op, &left) {
                    add_owned(left, &right)
                } else {
                    combine_in(code.mode, op, &left, &right)
                }
                .map_err(raise_eval)?,
            }
        } else if code.mode == EvalTag::Jq && adds_owned(op, &left) {
            add_owned(left, &right).map_err(raise_eval)?
        } else {
            combine_in(code.mode, op, &left, &right).map_err(raise_eval)?
        };
        self.check_built(&val)?;
        self.push_owned(val)
    }

    #[inline(never)]
    fn step_fold_add_slow(&mut self, acc_at: usize, err_at: usize, v: V) -> Result<(), Raise> {
        if matches!(&self.slots[err_at], Slot::Val(e) if e.as_owned().is_some_and(truthy)) {
            v.drop_fast();
            return Ok(());
        }
        if matches!(&self.slots[acc_at], Slot::Val(a) if matches!(a.as_owned(), Some(OwnedValue::Null)))
        {
            set_slot_val(&mut self.slots[acc_at], v);
            return self.check_memory();
        }
        let right = self.promote(v)?;
        if matches!(right, OwnedValue::Null) {
            return Ok(());
        }
        let Slot::Val(acc) = core::mem::replace(&mut self.slots[acc_at], Slot::Val(V::null()))
        else {
            // patchcov: coverage tolerate-line reason="unreachable: FoldAdd's accumulator slot is always Slot::Val"
            return Ok(());
        };
        let left = self.promote(acc)?;
        if matches!(left, OwnedValue::Null) {
            set_slot_val(&mut self.slots[acc_at], V::owned(right));
            return self.check_memory();
        }
        if let Some(res) = fast_jq_bin(ArithOp::Add, &left, &right) {
            left.drop_fast();
            right.drop_fast();
            set_slot_val(&mut self.slots[acc_at], V::owned(OwnedValue::Int(res)));
            return Ok(());
        }
        let added = if adds_owned(ArithOp::Add, &left) {
            add_owned(left, &right)
        } else {
            combine(ArithOp::Add, &left, &right)
        };
        match added {
            Ok(val) => {
                self.check_built(&val)?;
                set_slot_val(&mut self.slots[acc_at], V::owned(val));
                Ok(())
            }
            Err(e) => {
                set_slot_val(&mut self.slots[err_at], V::owned(e.payload()));
                Ok(())
            }
        }
    }

    #[inline(never)]
    fn step_fold_last_nth(&mut self, slot: u16, n: usize) -> Result<(), Raise> {
        let v = self.data.pop();
        let at = self.slot_at(0, slot);
        if let Slot::Ring(ring) = &mut self.slots[at] {
            if ring.buf.len() < n {
                ring.buf.push(v);
            } else {
                let old = core::mem::replace(&mut ring.buf[ring.head], v);
                old.drop_fast();
                ring.head += 1;
                if ring.head == n {
                    ring.head = 0;
                }
            }
        } else {
            let mut buf = Vec::with_capacity(n);
            buf.push(v);
            self.slots[at] = Slot::Ring(Box::new(Ring { buf, head: 0 }));
        }
        self.check_memory()
    }

    #[inline(never)]
    fn step_load_last_nth(&mut self, slot: u16, n: usize) -> Result<(), Raise> {
        let at = self.slot_at(0, slot);
        let val = match core::mem::replace(&mut self.slots[at], Slot::Val(V::null())) {
            Slot::Ring(mut ring) if ring.buf.len() == n => ring.buf.swap_remove(ring.head),
            _ => V::null(),
        };
        self.replace_top(val)
    }

    #[inline(never)]
    fn step_cmp_slow(&mut self, op: CompareOp, l: V) -> Result<(), Raise> {
        let l = self.promote_read(l)?;
        let r = self.pop_read()?;
        self.push_owned(OwnedValue::Bool(compare_in(self.code.mode, op, &l, &r)))
    }

    #[inline(never)]
    fn step_bin_k_slow(&mut self, op: ArithOp, k: u32) -> Result<(), Raise> {
        let code = self.code;
        let was = self.copied.get();
        let l = self.pop_owned()?;
        let r = &code.consts[k as usize];
        if is_number(&l) && is_number(r) {
            // Their answer is a new number ([`Self::promote_read`]).
            self.copied.set(was);
        }
        let v = if code.mode == EvalTag::Jq && adds_owned(op, &l) {
            add_owned(l, r)
        } else {
            combine_in(code.mode, op, &l, r)
        }
        .map_err(raise_eval)?;
        self.check_built(&v)?;
        self.push_owned(v)
    }

    #[inline(never)]
    fn step_cmp_k_slow(&mut self, op: CompareOp, k: u32) -> Result<(), Raise> {
        let code = self.code;
        let l = self.pop_read()?;
        let r = &code.consts[k as usize];
        self.push_owned(OwnedValue::Bool(compare_in(code.mode, op, &l, r)))
    }

    #[inline(never)]
    fn step_negate(&mut self) -> Result<(), Raise> {
        let code = self.code;
        let v = self.pop_owned()?;
        // `_negate` answers a fresh value, as `Interp`'s does.
        let out = if code.identities {
            let negated = negate_in(code.mode, v.clone()).map_err(raise_eval)?;
            fresh(negated, &[&v])
        } else {
            negate_in(code.mode, v).map_err(raise_eval)?
        };
        self.push_owned(out)
    }

    #[inline(never)]
    fn step_index(&mut self) -> Result<(), Raise> {
        let k = self.pop_owned()?;
        let c = self.data.pop();
        if let Some(node) = self.doc_node(&c)? {
            let v = self.index_node(node, &k)?;
            return self.push(v);
        }
        let parent = (V::DOC && self.code.extensions).then(|| c.clone_fast());
        let c = self.promote(c)?;
        let step_key = parent.as_ref().map(|_| resolved_step_key(&c, &k));
        let v = if self.reg.tracking() {
            self.tracked_index(c, k)?
        } else {
            self.it.jv_get(&c, &k)?
        };
        if let Some(parent) = parent {
            return self.push(V::step(v, parent, step_key.expect("computed above")));
        }
        self.push_owned(v)
    }

    #[inline(never)]
    fn step_index_k(&mut self, k: u32) -> Result<(), Raise> {
        let key = &self.code.consts[k as usize];
        let c = self.data.pop();
        if let Some(node) = self.doc_node(&c)? {
            let v = self.index_node(node, key)?;
            return self.push(v);
        }
        let parent = (V::DOC && self.code.extensions).then(|| c.clone_fast());
        let c = self.promote(c)?;
        let step_key = parent.as_ref().map(|_| resolved_step_key(&c, key));
        let v = if self.reg.tracking() {
            self.tracked_index(c, key.clone())?
        } else {
            self.it.jv_get(&c, key)?
        };
        if let Some(parent) = parent {
            return self.push(V::step(v, parent, step_key.expect("computed above")));
        }
        self.push_owned(v)
    }

    #[inline(never)]
    fn step_index_opt(&mut self, pc: usize) -> Result<Flow, Raise> {
        let k = self.pop_owned()?;
        let c = self.data.pop();
        if let Some(node) = self.doc_node(&c)? {
            // `INDEX_OPT` drops the get's own error, as below.
            return match self.index_node(node, &k) {
                Ok(v) => {
                    self.push(v)?;
                    Ok(Flow::Next(pc + 1))
                }
                Err(Raise::Error(_)) => Ok(Flow::Back),
                Err(other) => Err(other),
            };
        }
        let parent = (V::DOC && self.code.extensions).then(|| c.clone_fast());
        let c = self.promote(c)?;
        if !self.reg.intact(&c) {
            // `path_intact` raises under `INDEX_OPT` too.
            return Err(index_not_intact(&k, &c));
        }
        match self.it.jv_get(&c, &k) {
            Ok(v) => {
                let step_key = parent.as_ref().map(|_| resolved_step_key(&c, &k));
                if self.reg.tracking() {
                    self.track(k, v.clone());
                }
                if let Some(parent) = parent {
                    self.push(V::step(v, parent, step_key.expect("computed above")))?;
                } else {
                    self.push_owned(v)?;
                }
                Ok(Flow::Next(pc + 1))
            }
            // `INDEX_OPT` drops the get's own error, never an escape raised past every
            // handler.
            Err(Raise::Error(_)) => Ok(Flow::Back),
            Err(other) => Err(other),
        }
    }

    #[inline(never)]
    fn step_insert(&mut self) -> Result<(), Raise> {
        let input = self.data.pop();
        let v = self.pop_owned()?;
        let k = self.pop_owned()?;
        let object = self.pop_owned()?;
        let OwnedValue::String(mut name) = k else {
            return Err(raise_msg(EvalError::cannot_use_as_object_key(&k)));
        };
        let OwnedValue::Object(mut map) = object else {
            // patchcov: coverage tolerate-line reason="unreachable: compiler only emits Insert over an object"
            return Err(unsupported("an object constructor over a non-object"));
        };
        // `jv_object_set` stores the key `jv` itself, as the leaf's constructor does
        // (#7401); an object a live fork point still reaches was popped as a copy, which
        // the insert copies first (`jv_object_set` on a shared object).
        name.promote();
        map.insert_shared(name, v);
        let built = OwnedValue::Object(map);
        self.check_built(&built)?;
        self.push_owned(built)?;
        self.push(input)
    }

    #[inline(never)]
    fn step_set_path(&mut self) -> Result<(), Raise> {
        let code = self.code;
        let input = self.pop_owned()?;
        let path = self.pop_owned()?;
        let value = self.pop_owned()?;
        let written = match &path {
            OwnedValue::Array(keys) => {
                set_path_in(code.mode, input, keys, value).map_err(raise_eval)?
            }
            _ => {
                // Not an array: the leaf evaluator's own answer (its error).
                let call = Builtin::SetPath(
                    Box::new(Expr::tracked_value(path.clone())),
                    Box::new(Expr::tracked_value(value.clone())),
                );
                let mut out = None;
                emit_c_builtin(
                    code.mode,
                    &Expr::Builtin(call.clone()),
                    &call,
                    &input,
                    &[path, value],
                    &Reg::top(),
                    true,
                    &mut |v, _| {
                        // patchcov: coverage tolerate-line reason="unreachable: setpath with non-array path always raises"
                        out.get_or_insert(v);
                        // patchcov: coverage tolerate-line reason="unreachable: setpath with non-array path always raises"
                        Ok(())
                    },
                )?;
                // patchcov: coverage tolerate-line reason="unreachable: setpath with non-array path always raises"
                out.ok_or_else(|| unsupported("setpath answered nothing"))?
            }
        };
        self.check_built(&written)?;
        self.push_owned(written)
    }

    #[inline(never)]
    fn step_chain_walk(&mut self, k: u32, src: u16, at: u16, pc: usize) -> Result<Flow, Raise> {
        self.data.pop();
        let value_slot = self.slot_at(0, src);
        let at_slot = if at == NO_SLOT {
            usize::MAX
        } else {
            self.slot_at(0, at)
        };
        let depth = self.code.chains[k as usize].steps.len();
        let walk = Box::new(ChainWalk::new(k, value_slot, at_slot, depth));
        self.step_chain(walk, pc + 1)
    }

    #[inline(never)]
    fn step_get_path(&mut self) -> Result<(), Raise> {
        if V::DOC && self.code.extensions {
            let mut cur = self.data.pop();
            let path = self.pop_owned()?;
            let OwnedValue::Array(keys) = &path else {
                return Err(raise_msg(EvalError::path_must_be_array()));
            };
            for key in &**keys {
                if let Some(node) = self.doc_node(&cur)? {
                    cur = self.index_node(node, key)?;
                } else {
                    let c = self.promote(cur.clone_fast())?;
                    let next = self.it.jv_get(&c, key)?;
                    let step_key = resolved_step_key(&c, key);
                    cur = V::step(next, cur, step_key);
                }
            }
            return self.push(cur);
        }
        let input = self.pop_owned()?;
        let path = self.pop_owned()?;
        let OwnedValue::Array(keys) = &path else {
            return Err(raise_msg(EvalError::path_must_be_array()));
        };
        let mut value = input;
        for key in &**keys {
            value = self.it.jv_get(&value, key)?;
        }
        self.push_owned(value)
    }

    /// Collect the full path of `v` from its root (the document root for a document node or
    /// descendant of one, or `[]` for a built-value root) (#8611 Decision D2-b).
    #[cold]
    #[inline(never)]
    fn value_path(&self, v: &DocVal) -> Result<Vec<OwnedValue>, Raise> {
        let mut suffix: Vec<OwnedValue> = Vec::new();
        let mut cur = v;
        while let DocVal::Pos(p) = cur {
            suffix.push(p.key.clone());
            cur = &p.parent;
        }
        let mut path = match (cur, self.doc) {
            (DocVal::Node(node), Some(doc)) => doc.path(*node).map_err(Self::doc_raise)?,
            _ => Vec::with_capacity(suffix.len()),
        };
        path.extend(suffix.into_iter().rev());
        Ok(path)
    }

    /// Execute one of succinctly's position/metadata extensions directly on the call machine
    /// (#8611 Decision D2-b).
    #[cold]
    #[inline(never)]
    fn step_ext(&mut self, op: compile::ExtOp, pc: usize) -> Result<Flow, Raise> {
        use compile::ExtOp;
        if !V::DOC {
            // patchcov: coverage tolerate-line reason="unreachable: extension programs always run on Vm<DocVal>"
            return Err(unsupported("extension instruction on owned VM"));
        }
        let next = Flow::Next(pc + 1);
        match op {
            ExtOp::Key => {
                let v = self.data.pop();
                let doc_v = v.as_doc().expect("V::DOC");
                let key = match doc_v {
                    DocVal::Node(node) => {
                        let Some(doc) = self.doc else {
                            // patchcov: coverage tolerate-line reason="unreachable: DocVal::Node always has a document"
                            return Err(unsupported("a node without its document"));
                        };
                        match doc.key(*node).map_err(Self::doc_raise)? {
                            Some(k) => k,
                            None => return Ok(Flow::Back),
                        }
                    }
                    DocVal::Pos(p) => p.key.clone(),
                    DocVal::Owned(_) => return Ok(Flow::Back),
                };
                self.push_owned(key)?;
            }
            ExtOp::Path => {
                let v = self.data.pop();
                let path = self.value_path(v.as_doc().expect("V::DOC"))?;
                self.push_owned(OwnedValue::array_from(path))?;
            }
            ExtOp::Parent => {
                let v = self.data.pop();
                let parent = match v.as_doc().expect("V::DOC") {
                    DocVal::Node(node) => {
                        let Some(doc) = self.doc else {
                            // patchcov: coverage tolerate-line reason="unreachable: DocVal::Node always has a document"
                            return Err(unsupported("a node without its document"));
                        };
                        match doc.parent(*node) {
                            Some(p) => V::of_node(p),
                            None => return Ok(Flow::Back),
                        }
                    }
                    DocVal::Pos(p) => V::from_doc(p.parent.clone()),
                    DocVal::Owned(_) => return Ok(Flow::Back),
                };
                self.push(parent)?;
            }
            ExtOp::ParentN => {
                let n_val = self.pop_owned()?;
                let v = self.data.pop();
                let mut n = super::super::eval::classify_parent_n::<JqSemantics>(&n_val, 0)
                    .map_err(raise_eval)?;
                if n == 0 {
                    self.push(v)?;
                    return Ok(next);
                }
                let mut cur = v.as_doc().expect("V::DOC").clone();
                while n > 0 {
                    match cur {
                        DocVal::Pos(p) => {
                            cur = p.parent.clone();
                            n -= 1;
                        }
                        DocVal::Node(node) => {
                            let Some(doc) = self.doc else {
                                // patchcov: coverage tolerate-line reason="unreachable: DocVal::Node always has a document"
                                return Err(unsupported("a node without its document"));
                            };
                            match doc.ancestor(node, n) {
                                Some(anc) => {
                                    cur = DocVal::Node(anc);
                                    n = 0;
                                }
                                None => return Ok(Flow::Back),
                            }
                        }
                        DocVal::Owned(_) => return Ok(Flow::Back),
                    }
                }
                self.push(V::from_doc(cur))?;
            }
            ExtOp::Line => {
                let v = self.data.pop();
                let line = match (v.as_doc().expect("V::DOC"), self.doc) {
                    (DocVal::Node(node), Some(doc)) => doc.line(*node),
                    _ => 0,
                };
                self.push_owned(OwnedValue::Int(line))?;
            }
            ExtOp::Column => {
                let v = self.data.pop();
                let col = match (v.as_doc().expect("V::DOC"), self.doc) {
                    (DocVal::Node(node), Some(doc)) => doc.column(*node),
                    _ => 0,
                };
                self.push_owned(OwnedValue::Int(col))?;
            }
            ExtOp::DocumentIndex => {
                let v = self.data.pop();
                let di = match (v.as_doc().expect("V::DOC"), self.doc) {
                    (DocVal::Node(node), Some(doc)) => doc.document_index(*node),
                    _ => super::super::eval_generic::fallback_document_index(),
                };
                self.push_owned(OwnedValue::Int(di))?;
            }
            ExtOp::FileIndex => {
                let v = self.data.pop();
                let path = self.value_path(v.as_doc().expect("V::DOC"))?;
                let fi = super::super::eval_generic::file_index_for_path(&path);
                self.push_owned(OwnedValue::Int(fi))?;
            }
            ExtOp::Filename => {
                let v = self.data.pop();
                let path = self.value_path(v.as_doc().expect("V::DOC"))?;
                let name = super::super::eval_generic::filename_for_path(&path);
                self.push_owned(OwnedValue::String(name.into()))?;
            }
            ExtOp::Meta(kind) => {
                let v = self.data.pop();
                let text = match (v.as_doc().expect("V::DOC"), self.doc) {
                    (DocVal::Node(node), Some(doc)) => {
                        doc.node_meta(*node, kind).map_err(Self::doc_raise)?
                    }
                    (DocVal::Pos(p), _) if kind == NodeMeta::Alias => owned_alias_text(&p.value),
                    (DocVal::Owned(val), _) if kind == NodeMeta::Alias => owned_alias_text(val),
                    _ => String::new(),
                };
                self.push_owned(OwnedValue::String(text.into()))?;
            }
            ExtOp::AtOffset => {
                let args = self.pop_owned()?;
                let v = self.data.pop();
                let offset = match &args {
                    OwnedValue::Array(items) if items.len() == 1 => match items[0].as_i64() {
                        Some(i) if i >= 0 => i as usize,
                        _ => {
                            return Err(raise_msg(EvalError::new(
                                "at_offset requires a non-negative integer".to_string(),
                            )));
                        }
                    },
                    _ => {
                        return Err(raise_msg(EvalError::new(
                            "at_offset requires a non-negative integer".to_string(),
                        )));
                    }
                };
                let Some(node) = v.node() else {
                    return Err(raise_msg(EvalError::new(
                        "at_offset requires document cursor context".to_string(),
                    )));
                };
                let Some(doc) = self.doc else {
                    // patchcov: coverage tolerate-line reason="unreachable: DocVal::Node always has a document"
                    return Err(unsupported("a node without its document"));
                };
                match doc.at_offset(node, offset) {
                    Some(target) => self.push(V::of_node(target))?,
                    None => {
                        return Err(raise_msg(EvalError::new(format!(
                            "no node at offset {offset}"
                        ))));
                    }
                }
            }
            ExtOp::ValidatePosLine => {
                let line_args = self.pop_owned()?;
                let line = match &line_args {
                    OwnedValue::Array(items) if items.len() == 1 => match items[0].as_i64() {
                        Some(i) if i > 0 => i,
                        _ => {
                            return Err(raise_msg(EvalError::new(
                                "at_position requires positive integers for line".to_string(),
                            )));
                        }
                    },
                    _ => {
                        return Err(raise_msg(EvalError::new(
                            "at_position requires positive integers for line".to_string(),
                        )));
                    }
                };
                self.push_owned(OwnedValue::Int(line))?;
            }
            ExtOp::AtPosition => {
                let col_args = self.pop_owned()?;
                let v = self.data.pop();
                let line_val = self.pop_owned()?;
                let line = match line_val.as_i64() {
                    Some(i) if i > 0 => i as usize,
                    _ => {
                        // patchcov: coverage tolerate-line reason="unreachable: ValidatePosLine checked positive i64 before AtPosition"
                        return Err(raise_msg(EvalError::new(
                            "at_position requires positive integers for line".to_string(),
                        )));
                    }
                };
                let col = match &col_args {
                    OwnedValue::Array(items) if items.len() == 1 => match items[0].as_i64() {
                        Some(i) if i > 0 => i as usize,
                        _ => {
                            return Err(raise_msg(EvalError::new(
                                "at_position requires positive integers for column".to_string(),
                            )));
                        }
                    },
                    _ => {
                        return Err(raise_msg(EvalError::new(
                            "at_position requires positive integers for column".to_string(),
                        )));
                    }
                };
                let Some(node) = v.node() else {
                    return Err(raise_msg(EvalError::new(
                        "at_position requires document cursor context".to_string(),
                    )));
                };
                let Some(doc) = self.doc else {
                    // patchcov: coverage tolerate-line reason="unreachable: DocVal::Node always has a document"
                    return Err(unsupported("a node without its document"));
                };
                match doc.at_position(node, line, col) {
                    Some(target) => self.push(V::of_node(target))?,
                    None => {
                        return Err(raise_msg(EvalError::new(format!(
                            "no node at position line {line} column {col}"
                        ))));
                    }
                }
            }
        }
        Ok(next)
    }

    #[inline(never)]
    fn step_match_impl(&mut self) -> Result<(), Raise> {
        let input = self.pop_owned()?;
        let re = self.pop_owned()?;
        let mode = self.pop_owned()?;
        let test = self.pop_owned()?;
        let mut out = None;
        match_impl_over(
            self.code.mode,
            &input,
            &re,
            &mode,
            &test,
            &Reg::top(),
            &mut |v, _| {
                out.get_or_insert(v);
                Ok(())
            },
        )?;
        // patchcov: coverage tolerate-line reason="unreachable: test/2 and [match/2] answer once or raise"
        let v = out.ok_or_else(|| unsupported("_match_impl answered nothing"))?;
        self.check_built(&v)?;
        self.push_owned(v)
    }

    #[inline(never)]
    fn step_hook(&mut self, hook: Hook) -> Result<(), Raise> {
        let input = self.pop_owned()?;
        let a = self.pop_owned()?;
        let v = hook.over(self.code.mode, &input, &a)?;
        self.check_built(&v)?;
        self.push_owned(v)
    }

    /// `INDEX` while the register tracks a path (#7977 step 8): `path_intact` on the container,
    /// `jv_get`, then `path_append` of the key as given and the value.
    #[cold]
    #[inline(never)]
    fn tracked_index(&mut self, c: OwnedValue, k: OwnedValue) -> Result<OwnedValue, Raise> {
        if !self.reg.intact(&c) {
            return Err(index_not_intact(&k, &c));
        }
        let v = self.it.jv_get(&c, &k)?;
        self.track(k, v.clone());
        Ok(v)
    }

    /// `path_append`: the register moves to `value`, at `key` past its path. A no-op when it
    /// does not track (in a subexpression, or outside every `path(f)`).
    #[cold]
    #[inline(never)]
    fn track(&mut self, key: OwnedValue, value: OwnedValue) {
        let reg = core::mem::replace(&mut self.reg, Reg::top());
        self.reg = reg.append(key, value);
    }

    /// The key `EACH` appends for the `i`th element of `container`: the index of an array's, an
    /// object's own key `jv` ([`object_key`]).
    #[cold]
    #[inline(never)]
    fn element_key(&self, container: &OwnedValue, i: usize) -> OwnedValue {
        match container {
            OwnedValue::Object(map) => {
                // A key handed out unpromoted would be identical to nothing it should be (#7489).
                debug_assert!(self.it.key_ids.get(), "hands_out_keys missed an iteration");
                object_key(&map.iter_stored().as_slice()[i].0)
            }
            _ => OwnedValue::Int(i as i64),
        }
    }

    /// `PATH_BEGIN` (#7977 step 8): the register the path expression starts from is a new one,
    /// an empty path at the input (`[v] -> [v]`), and the one it replaces waits in slot `s` for
    /// [`Vm::path_end`]. jq keeps that register on its data stack, under a fork point that puts it
    /// back on a backtrack out of the expression; here every fork point below already restores
    /// the whole register it saved, and the slot is written again by the next `PATH_BEGIN` of
    /// this frame, which no fork point inside the expression outlives.
    #[cold]
    #[inline(never)]
    fn path_begin(&mut self, s: u16) -> Result<(), Raise> {
        // A run over a document runs no path form (`Compiled::reads_documents`), so the input
        // is owned; `promote` is that.
        let node = self.promote(self.data.top().clone())?;
        let inner = Reg {
            path: Some(PathList::default()),
            node,
            nest: 0,
        };
        let outer = core::mem::replace(&mut self.reg, inner);
        *self.slot(0, s) = Slot::Reg(Box::new(outer));
        Ok(())
    }

    /// `PATH_END`: the expression's output must be the register's node (`path_intact`); its path
    /// is the output (`[v] -> [path]`), and the register is the one [`Vm::path_begin`] kept in
    /// slot `s`, there for every later output of the expression too.
    #[cold]
    #[inline(never)]
    fn path_end(&mut self, s: u16) -> Result<(), Raise> {
        let v = self.pop_owned()?;
        if !self.reg.intact(&v) {
            return Err(raise_msg(EvalError::invalid_path_expression(&v)));
        }
        let keys = self.reg.path.as_ref().map_or(0, PathList::len);
        let path = self
            .reg
            .path
            .as_ref()
            .map_or(OwnedValue::Null, PathList::to_array);
        self.reg = match self.slot(0, s) {
            Slot::Reg(outer) => (**outer).clone(),
            // patchcov: coverage tolerate-line reason="unreachable: PATH_END runs only after its own PATH_BEGIN stored the register"
            _ => Reg::top(),
        };
        if keys > FREE_ENTRIES {
            self.charge_walk(keys - FREE_ENTRIES, &path)?;
        }
        self.push_owned(path)
    }

    /// Charge `path`, an output of a `path(f)` or a walking `paths` leaf, of `keys` keys past the
    /// 64th, against the run's single [`Vm::walk`], and refuse the run as past the memory limit
    /// ([`memory_refusal`]) once the keys of the paths its walks have output that the program
    /// still holds come to more than [`Limits::collected`] (#8269, #8382).
    ///
    /// A path walk with no end outputs paths a key longer each time, O(n²) keys after n outputs,
    /// and whatever holds them holds that much: a collector ([`Vm::charge_collected`]), but also
    /// a fork point inside the collector's body, a variable, a `reduce` state, an array that
    /// wraps each path, or many `path(f)` or `paths` calls across the run (`def g(p): path(p),
    /// g(p|.x); [g(.)|[.]]`). Which outputs are still held is read from samples, a path every
    /// [`WALK_SAMPLES`]th of the bound's keys: a sample nothing else holds is dropped, and the
    /// share of the samples still held, of the keys the run's walks have output, is what it holds.
    /// So walks that hold nothing they output (`[limit(n; path(w)) | length]`, `[g(.) | length]`,
    /// or a string built from each, `| "y" * length`) are not refused, as jq 1.7.1 answers them,
    /// whatever else the program holds. What it builds from a path that is not the path
    /// (`tostring`, its keys one by one, `$p + [k]`) is not the path's, and is bounded by the
    /// memory limit alone.
    ///
    /// The check is made at each sample and when the keys first pass the bound, so a run that
    /// holds every path is refused at the first path past it. The newest sample, which the walk is
    /// still outputting, is not counted, and nor is the heaviest held one, in the held share or the
    /// whole, so a program that holds only the last of its paths (`reduce path(w) as $p (null; $p)`)
    /// is never refused.
    #[cold]
    #[inline(never)]
    fn charge_walk(&mut self, keys: usize, path: &OwnedValue) -> Result<(), Raise> {
        let charged = self.walk.charge(self.limits.collected, keys, path);
        self.charged_walk(charged)
    }

    /// What [`WalkCharge::charge`] answered: the sample it took is the last
    /// ([`Self::last_sample`]); a walk past the bound is refused as past the memory limit.
    fn charged_walk(&mut self, charged: Charged) -> Result<(), Raise> {
        match charged {
            Charged::Quiet => Ok(()),
            Charged::Sampled(last) => {
                self.last_sample = last;
                Ok(())
            }
            Charged::Refused => {
                #[cfg(test)]
                {
                    self.walk_refused = true;
                }
                Err(memory_refusal())
            }
            Charged::NoRoom => Err(memory_refusal()),
        }
    }

    /// An output of the frame at `top`, charged to its loop, or to its owner's.
    #[inline(always)]
    fn count_output(&mut self, top: usize, owner: i32) -> Result<(), Raise> {
        let owner = if owner >= 0 { owner as usize } else { top };
        let counts = &mut self.frames.data[owner].value.counts;
        if counts.emitted < self.limits.outputs {
            counts.emitted += 1;
            Ok(())
        } else {
            self.charge_output(owner)
        }
    }

    /// An output charged to the loop of the frame at `owner`, once its count has reached
    /// [`Limits::outputs`] (or the loop is an uncounted `repeat`, whose `emitted` is above it):
    /// the shipped tail loop's output bound (#5379), checked before this output as the shipped
    /// loop checks after the one before; an eager `repeat`'s width (`REPEAT_WIDTH_BUDGET`, its
    /// count started that far below the bound); or an uncounted `repeat`'s round marked
    /// [`HEARD`].
    #[cold]
    #[inline(never)]
    fn charge_output(&mut self, owner: usize) -> Result<(), Raise> {
        let limit = self.limits.outputs;
        let code = self.code;
        let counts = &mut self.frames.data[owner].value.counts;
        if counts.rounds == UNCOUNTED {
            counts.emitted |= HEARD;
            return Ok(());
        }
        if counts.emitted > limit {
            let entry = &code.funcs[counts.entry() as usize];
            if entry.loop_name == Some("range") {
                // `range/3`'s numbers: the round that would output the one past
                // `MAX_RANGE_TOTAL` is refused, as the shipped `range` counts what it emits.
                if counts.rounds >= self.limits.rounds {
                    return Err(Raise::Fatal(range_max_exceeded_error()));
                }
                return Ok(());
            }
            if entry.loop_name == Some("repeat") {
                return Err(Raise::Fatal(iterations_refusal("repeat")));
            }
            if self.limits.memory.is_none() && self.limits.lazy.is_some() {
                // A probe still to be made is made here, past the output bound, where it decides
                // whether the loop goes on; an uncounted `repeat` (above) never gets here.
                if self.resolve_probe() {
                    self.frames.data[owner].value.counts.emitted = 0;
                    return Ok(());
                }
                let counts = &mut self.frames.data[owner].value.counts;
                if counts.taken() >= OUTPUT_BUDGET_AFTER_ROUNDS as u32 && entry.bounds_outputs() {
                    return Err(loop_outputs_refusal(&entry.name));
                }
                counts.emitted = counts.emitted.saturating_add(1);
                return Ok(());
            }
            if self.limits.memory.is_some() {
                // With a memory probe no loop is refused for its outputs (#8064): what a
                // collector holds is the memory bound's. The count starts again, so this path is
                // taken once per `Limits::outputs` outputs.
                counts.emitted = 0;
                return Ok(());
            }
            if counts.taken() >= OUTPUT_BUDGET_AFTER_ROUNDS as u32 && entry.bounds_outputs() {
                return Err(loop_outputs_refusal(&entry.name));
            }
        }
        counts.emitted = counts.emitted.saturating_add(1);
        Ok(())
    }

    /// Run leaf `k` on `Interp::eval` over its free variables: the first output continues at
    /// once, the rest (and an error after them) become a [`Kind::Values`] fork point.
    #[inline(never)]
    fn leaf(&mut self, k: u32, pc: usize) -> Result<Flow, Raise> {
        if self.reg.tracking() {
            return self.tracked_leaf(k, pc);
        }
        let code = self.code;
        let leaf = &code.leaves[k as usize];
        let input = self.data.pop();
        let input = match input.node() {
            // A run over a document (#7977 step 9): a leaf that reads a node it is handed runs on
            // the shipped evaluator over the node, through the index; one that never reads its
            // input is not handed the node, so nothing of it is read. A slice takes the node's
            // promoted value, whose slice shares its elements: decoded through the index, every
            // call would build its range afresh. Once the run has materialized the root, every
            // leaf takes the node's value, as the materializing machine's do.
            Some(node) if V::DOC => {
                if leaf.input_free {
                    OwnedValue::Null
                } else if leaf.shipped {
                    // yq mode: the shipped evaluator over the node, as the shipped route runs it.
                    return self.doc_leaf(k, node, pc);
                } else if let Some(kind) = leaf
                    .walks
                    .filter(|_| !self.doc.is_some_and(DocNodes::whole))
                {
                    // `paths` and `leaf_paths` over a document node (#8363): stream directly over
                    // the index without materializing the document root first.
                    self.check_clock()?;
                    return self.doc_walk_paths(node, kind, pc + 1);
                } else if (leaf.path || leaf.lazy_chain) && !self.switched()? {
                    // A native path builtin (#8296) or fused lazy `[...]` / `map(f)` chain
                    // (#8377, #8408) over a node runs on the shipped evaluator over the node
                    // ahead of `leaf.slices` (`doc_leaf` suspends `doc_memo` only for `leaf.path`,
                    // and keeps `doc_memo` active for `leaf.lazy_chain` so materialized containers
                    // preserve #8251 sharing and #8360 switching).
                    return self.doc_leaf(k, node, pc);
                } else if leaf.native || leaf.slices || self.switched()? {
                    self.node_owned(node)?
                } else if leaf.single {
                    return self.doc_single(k, node, pc);
                } else {
                    return self.doc_leaf(k, node, pc);
                }
            }
            _ => input.owned_value(),
        };
        if V::DOC {
            self.promote_vars(&leaf.vars)?;
        }
        // The free variables are read where they are, as the leaf reads them: no frame is
        // built for one, and none is copied unless the leaf reads it.
        let view = LeafView {
            vars: &leaf.vars,
            frames: &self.frames,
            slots: V::view(&self.slots, self.doc),
        };
        // A leaf of a cheap shape (#8221) answers without the interpreter; one it cannot answer
        // (an error, a kept input, a value that is no string) takes the path below.
        // A fold's answer is not promoted as a native leaf's are ([`promote_native`]), so a run
        // that can ask a value's identity takes the general path.
        // So are `transpose`'s (which holds the input's elements in new arrays) and `length`'s
        // (which can return a `NumberLiteral` that must get a fresh identity via `promote_native`
        // rather than sharing or missing the input's identity).
        let fast = leaf.fast.as_ref().filter(|f| {
            !(matches!(
                f,
                compile::FastLeaf::Fold(_)
                    | compile::FastLeaf::Transpose
                    | compile::FastLeaf::Length
            ) && self.code.identities)
        });
        let input = if let Some(fast) = fast {
            match fast_answer(self.code.mode, fast, &view, input) {
                FastAnswer::Hit(Ok(v)) => {
                    #[cfg(test)]
                    FAST_ANSWERS.with(|n| n.set(n.get() + 1));
                    self.check_clock()?;
                    self.check_leaf(&v)?;
                    self.push_owned(v)?;
                    return Ok(Flow::Next(pc + 1));
                }
                // As the bridge raises it ([`delegate_bound`]).
                FastAnswer::Hit(Err(e)) => {
                    #[cfg(test)]
                    FAST_ANSWERS.with(|n| n.set(n.get() + 1));
                    self.check_clock()?;
                    return Err(raise_eval(e));
                }
                FastAnswer::Miss(input) => input,
            }
        } else {
            input
        };
        // `paths` and `leaf_paths` alone (#8357, #8533): walked here, a path per resume.
        if let Some(kind) = leaf.walks {
            self.check_clock()?;
            let walk = match kind {
                compile::WalkPaths::All => PathWalk::new(input),
                compile::WalkPaths::Leaves => PathWalk::leaves(input),
            };
            return self.walk_paths(Box::new(walk), pc + 1);
        }
        // A native sort leaf over a value (#8311): sorted here, its keys computed on
        // `Interp::eval`, in place of the existing evaluator, which would write the value out and
        // index it again first.
        if let Some(sort) = &leaf.sorts {
            if let Some(v) = self.sort_value(sort, &view, &input)? {
                // A chain's later stages, which answer at most once.
                let (mut outputs, end) = match &sort.rest {
                    None => (alloc::vec![v], None),
                    Some(rest) => {
                        let env = Env::over_slots(&view);
                        let mut outputs = Vec::new();
                        let end = self.it.eval(rest, &env, v, Reg::top(), &mut |v, _| {
                            outputs.push(v);
                            Ok(())
                        });
                        (outputs, end.err())
                    }
                };
                // As a native leaf's outputs are ([`Self::native_leaf`]).
                if code.identities {
                    let keys = self.it.key_ids.get();
                    for v in &mut outputs {
                        promote_native(v, keys);
                    }
                }
                self.check_clock()?;
                return self.answer(V::owned_vec(outputs), end, pc);
            }
        }
        if leaf.native || leaf.shipped {
            let vars = leaf
                .vars
                .iter()
                .map(|(name, ..)| (&**name, view.var(name).unwrap_or(OwnedValue::Null)))
                .collect();
            return self.native_leaf(&leaf.expr, vars, input, pc);
        }
        let env = Env::over_slots(&view);
        let mut first = None;
        let mut rest = Vec::new();
        let mut full = false;
        let it = self.it;
        let body = leaf.owned_expr.as_ref().unwrap_or(&leaf.expr);
        let end = self.it.eval(body, &env, input, Reg::top(), &mut |v, _| {
            if first.is_none() {
                first = Some(v);
            } else {
                // Uncounted by the machine, as an accumulator is, but grown fallibly, and
                // a growth is a check point of the leaf's meter (#8381).
                if rest.len() == rest.capacity() {
                    if rest.capacity() >= METER_SLOTS {
                        it.meter_growth(rest.capacity())?;
                    }
                    if reserve(&mut rest).is_err() {
                        full = true;
                        return Err(Raise::Stop);
                    }
                }
                rest.push(v);
            }
            Ok(())
        });
        if full {
            return Err(self.current_def());
        }
        self.check_clock()?;
        let Some(v) = first else {
            return match end {
                Ok(()) => Ok(Flow::Back),
                Err(raise) => Err(raise),
            };
        };
        // What the leaf built is held from here on.
        self.check_leaf(&v)?;
        if !rest.is_empty() || end.is_err() {
            self.fork(Kind::Values {
                vals: V::owned_vec(rest).into_iter(),
                end: end.err(),
                resume: pc + 1,
            })?;
        }
        self.push_owned(v)?;
        Ok(Flow::Next(pc + 1))
    }

    /// A native sort or reverse leaf over a value ([`compile::SortLeaf`], #8311, #8364): `unique`
    /// of an array, `reverse` of an array in a chain, or a closure builtin's helper over its keys,
    /// `[.[] | [f]]`, computed on `Interp::eval` (an error there is `map([f])`'s); `None` for
    /// `unique` or `reverse` of anything else, which the existing evaluator answers.
    fn sort_value(
        &self,
        sort: &compile::SortLeaf,
        view: &LeafView<'_>,
        input: &OwnedValue,
    ) -> Result<Option<OwnedValue>, Raise> {
        let compile::SortKind::By { keys, hook, firsts } = &sort.kind else {
            return Ok(match (&sort.kind, input) {
                (compile::SortKind::Unique, OwnedValue::Array(items)) => {
                    Some(unique_of(self.code.mode, items))
                }
                (compile::SortKind::Reverse, OwnedValue::Array(items)) => Some(
                    OwnedValue::array_from(items.iter().rev().cloned().collect()),
                ),
                _ => None,
            });
        };
        let env = Env::over_slots(view);
        let mut got = None;
        self.it
            .eval(keys, &env, input.clone(), Reg::top(), &mut |v, _| {
                got.get_or_insert(v);
                Ok(())
            })?;
        // patchcov: coverage tolerate-line reason="unreachable: `[...]` answers once or raises"
        let keys = got.ok_or_else(|| unsupported("the keys answered nothing"))?;
        let v = hook.over(self.code.mode, input, &keys)?;
        if !*firsts {
            return Ok(Some(v));
        }
        let OwnedValue::Array(groups) = &v else {
            // patchcov: coverage tolerate-line reason="unreachable: `_group_by_impl` answers an array or raises"
            return Err(unsupported("groups that are no array"));
        };
        let firsts = groups
            .iter()
            .filter_map(|group| match group {
                OwnedValue::Array(items) => items.first().cloned(),
                _ => None,
            })
            .collect();
        Ok(Some(OwnedValue::Array(firsts)))
    }

    /// A leaf run over a node of the document (#7977 step 9): the shipped evaluator runs it on the
    /// node through the index ([`DocNodes::eval`]), its free variables bound around it, promoted
    /// first ([`Vm::promote_vars`]). Its outputs are nodes where it answers nodes, and are taken
    /// up as an `Interp` leaf's are. A native path leaf runs here too (#8296), as
    /// the shipped route runs it over the node: one that builds from its input with the
    /// run's memo set aside ([`DocNodes::eval_alone`], [`compile::LeafCode::path`]).
    #[cold]
    #[inline(never)]
    fn doc_leaf(&mut self, k: u32, node: usize, pc: usize) -> Result<Flow, Raise> {
        let code = self.code;
        let leaf = &code.leaves[k as usize];
        let Some(doc) = self.doc else {
            // patchcov: coverage tolerate-line reason="unreachable: only a run over a document holds a node"
            return Err(unsupported("a node without its document"));
        };
        self.promote_vars(&leaf.vars)?;
        // A run over a document asks no identity (`Compiled::reads_documents`), so a native leaf's
        // outputs need none of their own (`promote_native`).
        debug_assert!(!leaf.native || !code.identities);
        let eval = |body: &Expr, out: &mut Vec<DocVal>| {
            if leaf.path {
                doc.eval_alone(body, node, out)
            } else {
                doc.eval(body, node, out)
            }
        };
        let mut out = Vec::new();
        let end = if leaf.vars.is_empty() {
            eval(&leaf.expr, &mut out)
        } else {
            // Bound as `delegate_bound` binds a regex leaf's: each variable an `as` around the
            // leaf, the outermost first, which the shipped evaluator substitutes.
            let mut body = leaf.expr.clone();
            for (name, level, idx) in leaf.vars.iter().rev() {
                let at = self.slot_at(*level, *idx);
                let value = match &self.slots[at] {
                    Slot::Val(v) => match v.as_owned() {
                        Some(owned) => owned.clone(),
                        None => self.promote(v.clone_fast())?,
                    },
                    _ => OwnedValue::Null,
                };
                body = Expr::As {
                    expr: Box::new(Expr::tracked_value(value)),
                    var: String::from(&**name),
                    body: Box::new(body),
                };
            }
            eval(&body, &mut out)
        };
        self.check_clock()?;
        if code.keeps_nodes
            && out.iter().any(|v| {
                matches!(
                    v,
                    DocVal::Owned(OwnedValue::Array(_) | OwnedValue::Object(_))
                )
            })
        {
            // A container the leaf built over the node, which the shipped route holds as built
            // from the node's cursors (its elements keep their tags and their text) and the
            // machine as owned values: the document goes back to the shipped route
            // ([`Self::node_owned`]).
            self.restart.set(true);
            return Err(Raise::Stop);
        }
        self.note_built(&out);
        let end = end.map(Self::doc_control);
        self.answer(V::from_docs(out), end, pc)
    }

    /// Note a container a leaf built over a node as a copy of the node's ([`Self::copied`], #8332):
    /// it may hold the node's members, which the run can hand on from it as owned values.
    fn note_built(&self, out: &[DocVal]) {
        if out.iter().any(|v| {
            matches!(
                v,
                DocVal::Owned(OwnedValue::Array(_) | OwnedValue::Object(_)) | DocVal::Pos(_)
            )
        }) {
            self.copied.set(true);
        }
    }

    /// A leaf that is a field, an index, `type` or `length` alone ([`compile::LeafCode::single`])
    /// over a node: read in one step ([`DocNodes::single`], #8288), its one output taken up as
    /// [`Self::answer`] takes it up, or its error raised.
    #[cold]
    #[inline(never)]
    fn doc_single(&mut self, k: u32, node: usize, pc: usize) -> Result<Flow, Raise> {
        let code = self.code;
        let Some(doc) = self.doc else {
            // patchcov: coverage tolerate-line reason="unreachable: only a run over a document holds a node"
            return Err(unsupported("a node without its document"));
        };
        let Some(read) = doc.single(&code.leaves[k as usize].expr, node) else {
            // patchcov: coverage tolerate-line reason="unreachable: a single leaf answers one output or an error"
            return self.doc_leaf(k, node, pc);
        };
        let v = read.map_err(Self::doc_raise)?;
        self.check_clock()?;
        match &v {
            DocVal::Owned(owned) => self.check_leaf(owned)?,
            DocVal::Pos(p) => self.check_leaf(&p.value)?,
            DocVal::Node(_) => self.check_memory()?,
        }
        self.push(V::from_doc(v))?;
        Ok(Flow::Next(pc + 1))
    }

    /// Promote every variable in `vars` that holds a document node, in its slot, before a leaf
    /// that reads it runs (#7977 step 9): a leaf reads owned values, and a variable read by many
    /// leaves is materialized once, not once per leaf. The value is the same, so a fork point that
    /// resumes into the slot finds what it saved. In an extension program (#8611), keep the
    /// `DocVal::Node` in its slot so a later read still sees its document position, while still
    /// validating decodability before `LeafView::value_at` reads it; `DocVal::Pos` already holds
    /// an `OwnedValue` and is skipped without cloning.
    fn promote_vars(&mut self, vars: &[(Box<str>, u16, u16)]) -> Result<(), Raise> {
        for (_, level, idx) in vars {
            let at = self.slot_at(*level, *idx);
            let node = match &self.slots[at] {
                Slot::Val(v) if v.node().is_some() => v.clone(),
                _ => continue,
            };
            let owned = self.promote(node)?;
            if !self.code.extensions {
                self.slots[at] = Slot::Val(V::owned(owned));
            }
        }
        Ok(())
    }

    /// Take up a leaf's `outputs` and the escape that ended it: the first continues at once, the
    /// rest (and the escape after them) become a [`Kind::Values`] fork point.
    fn answer(&mut self, outputs: Vec<V>, end: Option<Raise>, pc: usize) -> Result<Flow, Raise> {
        let mut outputs = outputs.into_iter();
        let Some(v) = outputs.next() else {
            return end.map_or(Ok(Flow::Back), Err);
        };
        match v.as_owned() {
            Some(owned) => self.check_leaf(owned)?,
            None => self.check_memory()?,
        }
        if outputs.len() > 0 || end.is_some() {
            self.fork(Kind::Values {
                vals: outputs,
                end,
                resume: pc + 1,
            })?;
        }
        self.push(v)?;
        Ok(Flow::Next(pc + 1))
    }

    /// `EACH` over a node of the document (#7977 step 9): the shipped evaluator's `.[]` over the
    /// node ([`DocNodes::eval`]), whose elements are nodes, taken up as a leaf's outputs are.
    /// `EACH_OPT` over a scalar answers nothing, and drops the error the iteration raises, but
    /// not a scalar that does not decode: the shipped `.[]?` raises that, as jq rejects the
    /// document.
    #[cold]
    #[inline(never)]
    fn each_node(&mut self, node: usize, opt: bool, pc: usize) -> Result<Flow, Raise> {
        let Some(doc) = self.doc else {
            // patchcov: coverage tolerate-line reason="unreachable: only a run over a document holds a node"
            return Err(unsupported("a node without its document"));
        };
        let kind = doc.kind(node);
        if opt && kind == NodeKind::Scalar {
            return match doc.decodes(node) {
                Err(e) if e.is_uncatchable() => Err(Raise::Fatal(e)),
                _ => Ok(Flow::Back),
            };
        }
        // An object's members are checked whole first, as the shipped `.[]` checks them, then
        // handed out one per resumption (#8288).
        if kind == NodeKind::Object && !self.reg.tracking() {
            let mut members = Vec::new();
            if let Err(e) = doc.members(node, &mut members) {
                let raise = Self::doc_raise(e);
                return if opt && raise.is_error() {
                    Ok(Flow::Back)
                } else {
                    Err(raise)
                };
            }
            let mut members = members.into_iter();
            let Some(first) = members.next() else {
                return Ok(Flow::Back);
            };
            self.next_member(first, members, pc + 1)?;
            return Ok(Flow::Next(pc + 1));
        }
        // An array hands out one element per resumption, as the shipped `.[]` streams it, so a
        // consumer that stops (`first`, `limit`, a `break`) reads no more of it (#8251's review).
        if kind == NodeKind::Array && !self.reg.tracking() {
            if let Some(first) = doc.first_element(node) {
                self.fork(Kind::EachNode {
                    array: node,
                    elem: first,
                    index: 0,
                    resume: pc + 1,
                })?;
                self.check_memory()?;
                self.push(V::of_node(first))?;
                return Ok(Flow::Next(pc + 1));
            }
        }
        let mut out = Vec::new();
        let iterate = Expr::Iterate;
        let mut end = doc.eval(&iterate, node, &mut out).map(Self::doc_control);
        if opt && end.as_ref().is_some_and(Raise::is_error) {
            end = None;
        }
        self.answer(V::from_docs(out), end, pc)
    }

    /// Resume [`Kind::EachNode`]: push the element after `elem` (at `index`) of the array node
    /// `array`, forking for the one after it, and answer whether there was one. Once the run has
    /// materialized the document, the rest come from the array's value, as `EACH` over it hands
    /// them out ([`Kind::Each`]).
    #[cold]
    #[inline(never)]
    fn next_node_element(
        &mut self,
        array: usize,
        elem: usize,
        index: usize,
        resume: usize,
    ) -> Result<bool, Raise> {
        let Some(doc) = self.doc else {
            // patchcov: coverage tolerate-line reason="unreachable: only a run over a document holds a node"
            return Err(unsupported("a node without its document"));
        };
        let next = index + 1;
        if self.switched()? {
            let container = self.node_owned(array)?;
            if next >= length(&container) {
                return Ok(false);
            }
            let v = element(&container, next);
            if next + 1 < length(&container) {
                self.fork(Kind::Each {
                    container,
                    parent: None,
                    next: next + 1,
                    resume,
                })?;
            }
            self.push_owned(v)?;
            return Ok(true);
        }
        let Some(after) = doc.next_element(array, elem).map_err(Self::doc_raise)? else {
            return Ok(false);
        };
        self.fork(Kind::EachNode {
            array,
            elem: after,
            index: next,
            resume,
        })?;
        self.check_memory()?;
        self.push(V::of_node(after))?;
        Ok(true)
    }

    /// Hand out `member`, the next value of an object node `EACH` iterates ([`Kind::EachMembers`]),
    /// forking for the rest. Once the run has materialized the document a member is still a node,
    /// which every instruction then reads as its value.
    fn next_member(
        &mut self,
        member: usize,
        rest: alloc::vec::IntoIter<usize>,
        resume: usize,
    ) -> Result<(), Raise> {
        if let Some(doc) = self.doc {
            doc.read_member(member);
        }
        if rest.len() > 0 {
            self.fork(Kind::EachMembers {
                members: rest,
                resume,
            })?;
        }
        self.check_memory()?;
        self.push(V::of_node(member))
    }

    /// `INDEX` of a node of the document by `key` (#7977 step 9): a member of an object node by a
    /// string, or an element of an array node by an integer, read through the index by the
    /// shipped evaluator ([`DocNodes::eval`]); any other pair is read as `jv_get` reads the node's
    /// owned value.
    #[cold]
    #[inline(never)]
    fn index_node(&self, node: usize, key: &OwnedValue) -> Result<V, Raise> {
        let Some(doc) = self.doc else {
            // patchcov: coverage tolerate-line reason="unreachable: only a run over a document holds a node"
            return Err(unsupported("a node without its document"));
        };
        let expr = match (doc.kind(node), key) {
            (NodeKind::Object, OwnedValue::String(name)) => {
                Expr::Field(String::from(name.as_str()))
            }
            (
                NodeKind::Array,
                OwnedValue::Int(idx) | OwnedValue::NumberLiteral(NumberRepr::Int(idx), _),
            ) => Expr::Index {
                idx: *idx,
                key: None,
            },
            (
                NodeKind::Array,
                OwnedValue::Float(d) | OwnedValue::NumberLiteral(NumberRepr::Float(d), _),
            ) if self.code.extensions && !d.is_nan() => {
                let idx = i64::from(d.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32);
                Expr::Index { idx, key: None }
            }
            _ => {
                let c = self.node_owned(node)?;
                let v = self.it.jv_get(&c, key)?;
                return if self.code.extensions {
                    let step_key = resolved_step_key(&c, key);
                    Ok(V::step(v, V::of_node(node), step_key))
                } else {
                    Ok(V::owned(v))
                };
            }
        };
        if let Some(read) = doc.single(&expr, node) {
            return match read.map_err(Self::doc_raise)? {
                DocVal::Node(child) => Ok(V::of_node(child)),
                DocVal::Owned(v) if self.code.extensions => {
                    Ok(V::step(v, V::of_node(node), key.clone()))
                }
                other => Ok(V::from_doc(other)),
            };
        }
        // patchcov: coverage tolerate reason="unreachable: a field or an index answers one output or an error"
        let mut out = Vec::new();
        if let Some(end) = doc.eval(&expr, node, &mut out) {
            return Err(Self::doc_control(end));
        }
        Ok(V::from_docs(out).pop().unwrap_or_else(V::null))
        // patchcov: coverage end
    }

    /// Advance a lazy static-chain walk ([`ChainWalk`], #8358), pushing a [`Kind::Chain`] fork
    /// point when further paths remain.
    fn step_chain(&mut self, mut walk: Box<ChainWalk>, resume: usize) -> Result<Flow, Raise> {
        let steps = &self.code.chains[walk.chain as usize].steps;
        let want_leaf = walk.at_slot != usize::MAX;
        let next = {
            let Some(root) = self.slots.get(walk.value_slot).and_then(|slot| match slot {
                Slot::Val(v) => v.as_owned(),
                _ => None,
            }) else {
                // patchcov: coverage tolerate-line reason="unreachable: ChainWalk only runs over an owned value slot"
                return Err(unsupported("chain walk over non-owned value"));
            };
            walk.next_item(self.it, steps, root, want_leaf)?
        };
        let Some((path, leaf)) = next else {
            return Ok(Flow::Back);
        };
        let at_slot = walk.at_slot;
        if walk.more() {
            self.fork(Kind::Chain { walk, resume })?;
        }
        if let Some(leaf) = leaf {
            if let Some(slot) = self.slots.get_mut(at_slot) {
                *slot = Slot::Val(V::owned(path));
            }
            self.push_owned(leaf)?;
        } else {
            self.push_owned(path)?;
        }
        Ok(Flow::Next(resume))
    }

    /// The next output of `paths` (#8357) from `walk`, with a fork point that resumes the walk
    /// when more remain; `Flow::Back` when none does. Each path is built as the shipped `paths`
    /// builds it (`collect_paths`), and given storage of its own as a native leaf's outputs are
    /// ([`promote_native`]).
    fn walk_paths(&mut self, mut walk: Box<PathWalk>, resume: usize) -> Result<Flow, Raise> {
        let Some(mut path) = walk.next() else {
            return Ok(Flow::Back);
        };
        #[cfg(test)]
        PATHS_WALKED.with(|n| n.set(n.get() + 1));
        if self.code.identities {
            promote_native(&mut path, self.it.key_ids.get());
        }
        self.check_leaf(&path)?;
        // A path past 64 keys is charged as `PATH_END` charges a `path(f)`'s ([`Self::charge_walk`]).
        if let OwnedValue::Array(items) = &path {
            if items.len() > FREE_ENTRIES {
                self.charge_walk(items.len() - FREE_ENTRIES, &path)?;
            }
        }
        if walk.more() {
            self.fork(Kind::Paths { walk, resume })?;
        }
        self.push_owned(path)?;
        Ok(Flow::Next(resume))
    }

    /// Start a cursor-backed `paths` / `leaf_paths` walk over `node` (#8363).
    fn doc_walk_paths(
        &mut self,
        node: usize,
        kind: compile::WalkPaths,
        resume: usize,
    ) -> Result<Flow, Raise> {
        let Some(doc) = self.doc else {
            // patchcov: coverage tolerate-line reason="unreachable: only a run over a document holds a node"
            return Err(unsupported("a node without its document"));
        };
        let leaves = matches!(kind, compile::WalkPaths::Leaves);
        let walk = DocPathWalk::new(doc, node, leaves).map_err(Self::doc_raise)?;
        self.step_doc_walk_paths(Box::new(walk), resume)
    }

    /// The next output of a cursor-backed `paths` / `leaf_paths` walk (#8363), with a fork point
    /// that resumes the walk when more remain; `Flow::Back` when none does.
    fn step_doc_walk_paths(
        &mut self,
        mut walk: Box<DocPathWalk>,
        resume: usize,
    ) -> Result<Flow, Raise> {
        let Some(doc) = self.doc else {
            // patchcov: coverage tolerate-line reason="unreachable: only a run over a document holds a node"
            return Err(unsupported("a node without its document"));
        };
        let Some(path) = walk.next(doc).map_err(Self::doc_raise)? else {
            return Ok(Flow::Back);
        };
        #[cfg(test)]
        PATHS_WALKED.with(|n| n.set(n.get() + 1));
        // A run over a document asks no identity (`Compiled::reads_documents`), so a walking
        // `paths`/`leaf_paths` leaf's outputs need none of their own (`promote_native`).
        debug_assert!(!self.code.identities);
        self.check_leaf(&path)?;
        // A path past 64 keys is charged as `PATH_END` charges a `path(f)`'s ([`Self::charge_walk`]).
        if let OwnedValue::Array(items) = &path {
            if items.len() > FREE_ENTRIES {
                self.charge_walk(items.len() - FREE_ENTRIES, &path)?;
            }
        }
        if walk.more() {
            self.fork(Kind::DocPaths { walk, resume })?;
        }
        self.push_owned(path)?;
        Ok(Flow::Next(resume))
    }

    /// [`Self::leaf`] while the register tracks a path (#7977 step 8): the leaf runs from the
    /// register, and each output carries the register it left, which the machine takes up with
    /// it. A register that does not track goes through a leaf unchanged (`Interp` moves only one
    /// that tracks), so a leaf run without one starts from `Reg::top()` and leaves the register
    /// as it was. A native leaf ([`compile::LeafCode::native`]) runs here on `Interp::eval` too,
    /// whose answer carries the register: only a static path target holds one, and there only
    /// in a subexpression, which tracks nothing (`compile::asks_identity`), so this is a
    /// backstop (#8248).
    #[cold]
    #[inline(never)]
    fn tracked_leaf(&mut self, k: u32, pc: usize) -> Result<Flow, Raise> {
        let code = self.code;
        let leaf = &code.leaves[k as usize];
        let input = self.pop_owned()?;
        let view = LeafView {
            vars: &leaf.vars,
            frames: &self.frames,
            slots: V::view(&self.slots, self.doc),
        };
        let env = Env::over_slots(&view);
        let mut first = None;
        let mut rest = Vec::new();
        let mut full = false;
        let body = leaf.owned_expr.as_ref().unwrap_or(&leaf.expr);
        let end = self
            .it
            .eval(body, &env, input, self.reg.clone(), &mut |v, r| {
                if first.is_none() {
                    first = Some((v, r));
                } else {
                    if rest.len() == rest.capacity() && reserve(&mut rest).is_err() {
                        full = true;
                        return Err(Raise::Stop);
                    }
                    rest.push((v, r));
                }
                Ok(())
            });
        if full {
            return Err(self.current_def());
        }
        self.check_clock()?;
        let Some((v, reg)) = first else {
            return match end {
                Ok(()) => Ok(Flow::Back),
                Err(raise) => Err(raise),
            };
        };
        self.check_leaf(&v)?;
        if !rest.is_empty() || end.is_err() {
            self.fork(Kind::TrackedValues {
                vals: rest.into_iter(),
                end: end.err(),
                resume: pc + 1,
            })?;
        }
        self.reg = reg;
        self.push_owned(v)?;
        Ok(Flow::Next(pc + 1))
    }

    /// A native leaf ([`compile::LeafCode::native`]): `expr`, a regex or path builtin, which the
    /// existing evaluator runs on `input` with the leaf's free variables `vars` bound around it,
    /// its outputs and its trailing error then answered as [`Self::leaf`] answers an
    /// `Interp::eval` leaf's.
    ///
    /// In code that can ask a value's identity ([`Code::identities`]) each output's strings,
    /// number literals and keys get storage of their own first ([`promote_native`]): a static
    /// path target navigating into one asks the identity of what it navigated to, which an
    /// unpromoted scalar never has (#8248). Elsewhere no identity is ever asked, and promoting
    /// every string of a `[splits(",")]` would cost a fifth of its run.
    ///
    /// What such a leaf collects (`[paths]`, `[tostream]`) never goes through `APPEND`, so it is
    /// not charged to [`Limits::collected`] (#8241): the existing evaluator builds it, under its
    /// own bounds and the memory limit, as the shipped route does. A collector of the
    /// machine's that takes the leaf's array is charged for it as for any other.
    #[inline(never)]
    fn native_leaf(
        &mut self,
        expr: &Expr,
        vars: Vec<(&str, OwnedValue)>,
        input: OwnedValue,
        pc: usize,
    ) -> Result<Flow, Raise> {
        let (mut outputs, end) = delegate_bound(self.code.mode, expr, vars, &input);
        if self.code.identities {
            let keys = self.it.key_ids.get();
            for v in &mut outputs {
                promote_native(v, keys);
            }
        }
        self.check_clock()?;
        self.answer(V::owned_vec(outputs), end, pc)
    }

    /// One output of `inputs` (#7977 step 7), resuming at `resume`: the next document, read now
    /// and not before, with a fork point that reads the one after it when it is resumed, so a
    /// consumer that stops (`first(inputs)`, `limit`, a `break`) leaves the rest of the queue to
    /// later reads and the CLI's own loop, as jq's `inputs` (`try repeat(input) catch ...`) and the
    /// shipped `each_inputs` do. The end of the queue backtracks, and a parse error is raised here,
    /// as `inputs` re-raises it (#2961).
    fn next_input(&mut self, resume: usize) -> Result<Flow, Raise> {
        let Some(doc) = super::super::eval::read_next_input().map_err(raise_eval)? else {
            return Ok(Flow::Back);
        };
        let doc = self.read_document(doc)?;
        self.fork(Kind::Inputs(resume))?;
        self.push_owned(doc)?;
        Ok(Flow::Next(resume))
    }

    /// A document `input` or `inputs` read, as the shipped `input` hands one to a leaf
    /// (`emit_c_builtin`): its identities are promoted only when the code can ask one
    /// ([`Code::identities`], #7401, #7489, #8358), and it is held from here on, as what a leaf
    /// built.
    fn read_document(&mut self, mut doc: OwnedValue) -> Result<OwnedValue, Raise> {
        if self.code.identities {
            doc.promote_identities(self.it.key_ids.get());
        }
        self.check_leaf(&doc)?;
        Ok(doc)
    }

    /// Fast path for popping `[..., arg0, input] -> [..., input]` and returning `arg0` in place
    /// when both top blocks are free, adjacent, and at the top of `self.data` (#8349).
    #[inline(always)]
    fn try_pop_one_value_arg(&mut self) -> Option<V> {
        let a_idx = self.data.index;
        let b_idx = self.data.data[a_idx as usize].next as isize;
        if a_idx > self.data.limit
            && b_idx > self.data.limit
            && b_idx + 1 == a_idx
            && (a_idx as usize) + 1 == self.data.data.len()
            && (self.data.data[b_idx as usize].next as isize).max(self.data.limit) + 1 == b_idx
        {
            let block = self.data.data.pop()?;
            self.data.index = b_idx;
            Some(core::mem::replace(
                &mut self.data.data[b_idx as usize].value,
                block.value,
            ))
        } else {
            None
        }
    }

    /// Resolve one argument specification into a slot, reading from `self.data` / `cur`.
    #[inline(always)]
    fn eval_arg_spec(
        &mut self,
        spec: ArgSpec,
        cur: isize,
        tracking: bool,
    ) -> Result<Slot<V>, Raise> {
        Ok(match spec {
            ArgSpec::Value => Slot::Val(self.data.pop()),
            ArgSpec::RangeStart if tracking => Slot::Val(self.data.pop()),
            ArgSpec::RangeStart => {
                let start = self.pop_owned()?;
                Slot::Val(V::owned(range_by_start(start)))
            }
            ArgSpec::Lambda(l) => Slot::Clo(Closure {
                func: l,
                frame: cur,
            }),
            ArgSpec::Ref { level, idx } => match self.slot(level, idx) {
                Slot::Clo(c) => Slot::Clo(*c),
                // patchcov: coverage tolerate-line reason="unreachable: compiler only emits Ref for closure parameter slots"
                _ => return Err(unsupported("a parameter slot without a closure")),
            },
        })
    }

    /// Compute the `(ret, exit)` link of a call's new frame, popping the caller's frame for
    /// `Tail::Pop`.
    #[inline(always)]
    fn call_link(&mut self, pc: usize, cur: isize, caller: FrameRec, tail: Tail) -> (u32, i32) {
        match tail {
            Tail::No => {
                // The compiler declines a program of `u32::MAX` instructions or more.
                ((pc + 1) as u32, -1)
            }
            Tail::Pop => {
                // `TAIL_CALL_JQ`: the frame goes before its successor comes; nothing the new
                // frame holds refers to it. Only that frame goes: the callee may close over the
                // one below it, which an `exit` would return past.
                if !self.frames.top_free() && !self.forks.is_empty() {
                    self.drop_dead_forks();
                }
                let exit = self.exit_of_top();
                (self.pop_top_frame().ret, exit)
            }
            Tail::Keep => {
                let exit = if caller.exit >= 0 {
                    caller.exit
                } else {
                    self.frames.data[cur as usize].next
                };
                (caller.ret, exit)
            }
        }
    }

    /// `CALL_JQ` / `TAIL_CALL_JQ`: bind the arguments into a new frame and jump to the
    /// callee's entry. A tail call pops the caller's frame first (it holds nothing the callee
    /// refers to, [`compile`]'s `mark_tails`), so a tail loop runs in constant frames. A tail call
    /// to a callee that closes over the caller's frame (`Tail::Keep`) keeps that frame, and the
    /// callee returns past it, so an output of a loop through a nested `def` returns at once
    /// rather than through every frame the loop has kept.
    #[inline(never)]
    fn call(
        &mut self,
        pc: usize,
        callee: Callee,
        args: &[ArgSpec],
        tail: Tail,
        crossing: bool,
    ) -> Result<Flow, Raise> {
        let code = self.code;
        let cur = self.frames.index;
        let (func, env) = match callee {
            Callee::Def { func, level } => (
                func,
                if level == NO_LEVEL {
                    -1
                } else {
                    self.frame_at(level)
                },
            ),
            Callee::Param { level, idx } => match self.slot(level, idx) {
                Slot::Clo(c) => (c.func, c.frame),
                _ => return Err(unsupported("a parameter slot without a closure")),
            },
        };
        let f = &code.funcs[func as usize];
        let nslots = f.nslots as usize;
        if !self.room_for_call(nslots) {
            return Err(self.call_refusal(func));
        }
        let caller = self.frames.data[cur as usize].value;
        let counts = if tail == Tail::No && f.loop_name.is_none() {
            Counts::fresh(func)
        } else if tail == Tail::Pop
            && caller.func == func
            && caller.counts.rounds != UNCOUNTED
            && !f.binds
            && if crossing {
                caller.counts.segments < self.limits.segments
            } else {
                caller.counts.rounds < self.limits.rounds
            }
        {
            // A self tail call: the next round of the loop, charged one, or, when it crossed a
            // stage, the next segment (#8060).
            if crossing {
                caller.counts.next_segment(caller.counts.segments + 1)
            } else {
                caller.counts.next_round(caller.counts.rounds + 1)
            }
        } else {
            let declared = matches!(callee, Callee::Def { level: 0, .. });
            match self.loop_counts(func, tail, declared, crossing)? {
                Some(counts) => counts,
                // An uncounted `repeat` past its empty rounds: its stream ends, as on the
                // shipped routes.
                None => return Ok(Flow::Back),
            }
        };
        if args.is_empty() {
            let link = self.call_link(pc, cur, caller, tail);
            let base = self.slots.len() as u32;
            self.frames.push(FrameRec {
                func,
                counts,
                ret: link.0,
                exit: link.1,
                env: env as i32,
                base,
            });
            for _ in 0..nslots {
                self.slots.push(Slot::Val(V::null()));
            }
            let i = self.data.index;
            let next = self.data.data[i as usize].next as isize;
            if self.data.data.len() != i as usize + 1 || next.max(self.data.limit) + 1 != i {
                let input = self.data.pop();
                self.push(input)?;
            }
            return Ok(Flow::Next(f.entry));
        }
        if matches!(args, [ArgSpec::Value]) {
            let link = self.call_link(pc, cur, caller, tail);
            if let Some(arg0) = self.try_pop_one_value_arg() {
                let base = self.slots.len() as u32;
                self.frames.push(FrameRec {
                    func,
                    counts,
                    ret: link.0,
                    exit: link.1,
                    env: env as i32,
                    base,
                });
                self.slots.push(Slot::Val(arg0));
                for _ in 1..nslots {
                    self.slots.push(Slot::Val(V::null()));
                }
                return Ok(Flow::Next(f.entry));
            }
            let input = self.data.pop();
            let arg0 = self.data.pop();
            let base = self.slots.len() as u32;
            self.frames.push(FrameRec {
                func,
                counts,
                ret: link.0,
                exit: link.1,
                env: env as i32,
                base,
            });
            self.slots.push(Slot::Val(arg0));
            for _ in 1..nslots {
                self.slots.push(Slot::Val(V::null()));
            }
            self.push(input)?;
            return Ok(Flow::Next(f.entry));
        }
        let input = self.data.pop();
        let tracking = self.reg.tracking();
        if args.len() <= 4 {
            let mut small: [Option<Slot<V>>; 4] = [None, None, None, None];
            for (idx, &spec) in args.iter().enumerate().rev() {
                small[idx] = Some(self.eval_arg_spec(spec, cur, tracking)?);
            }
            let link = self.call_link(pc, cur, caller, tail);
            let base = self.slots.len() as u32;
            self.frames.push(FrameRec {
                func,
                counts,
                ret: link.0,
                exit: link.1,
                env: env as i32,
                base,
            });
            for slot in &mut small[..args.len()] {
                if let Some(s) = slot.take() {
                    self.slots.push(s);
                }
            }
            for _ in args.len()..nslots {
                self.slots.push(Slot::Val(V::null()));
            }
            self.push(input)?;
            return Ok(Flow::Next(f.entry));
        }
        // The arguments, last first: values come off the data stack.
        let mut scratch = core::mem::take(&mut self.scratch);
        scratch.clear();
        // `range/3` hands out `$from` itself first: while a path is tracked it stays the value the
        // caller computed, so a start that navigated to a number keeps its identity, as
        // `RANGE`'s does (#7977 step 8).
        for &spec in args.iter().rev() {
            scratch.push(self.eval_arg_spec(spec, cur, tracking)?);
        }
        let link = self.call_link(pc, cur, caller, tail);
        // `room_for_call` made room for the frame and its slots, so these pushes do not grow.
        let base = self.slots.len() as u32;
        self.frames.push(FrameRec {
            func,
            counts,
            ret: link.0,
            exit: link.1,
            env: env as i32,
            base,
        });
        while let Some(slot) = scratch.pop() {
            self.slots.push(slot);
        }
        for _ in args.len()..nslots {
            self.slots.push(Slot::Val(V::null()));
        }
        self.scratch = scratch;
        // The input may land above a protected block, so this one is checked.
        self.push(input)?;
        Ok(Flow::Next(f.entry))
    }

    #[cold]
    #[inline(never)]
    fn tail_jump_fallback(
        &mut self,
        pc: usize,
        func: u32,
        level: u16,
        nargs: u16,
        crossing: bool,
    ) -> Result<Flow, Raise> {
        const VALUE_ARGS: [ArgSpec; 8] = [ArgSpec::Value; 8];
        let n = nargs as usize;
        if n <= VALUE_ARGS.len() {
            self.call(
                pc,
                Callee::Def { func, level },
                &VALUE_ARGS[..n],
                Tail::Pop,
                crossing,
            )
        } else {
            let args = alloc::vec![ArgSpec::Value; n];
            self.call(pc, Callee::Def { func, level }, &args, Tail::Pop, crossing)
        }
    }

    /// [`Insn::TailJump`]: a self tail call whose arguments (if any) are all passed by value, in
    /// a definition that makes no closure over its frame (#7977 step 4, #8349). When the call is
    /// the next round of the loop (as `call`'s self tail call reads it: counted, below the cap)
    /// and, once the dead fork points are dropped as `call` drops them, no fork point protects
    /// the frame, the round runs in the frame it is in: the state is the one `call` would reach
    /// by popping the frame and pushing its successor in the same place (the same function,
    /// static link, return address, `exit` and slot base, the loop's counts a round on, the
    /// value argument slots overwritten and extra locals reset to `null`, the input on top),
    /// without building a new frame. Anything else is `call`'s `Tail::Pop` call, which keeps the
    /// frame a fork point protects, and counts or refuses a round past the cap. A jump that
    /// `crossing` a stage is a segment of the loop rather than a round, as `call` counts it
    /// (#8060).
    #[inline(always)]
    fn tail_jump(
        &mut self,
        pc: usize,
        func: u32,
        level: u16,
        nargs: u16,
        crossing: bool,
    ) -> Result<Flow, Raise> {
        let code = self.code;
        let f = &code.funcs[func as usize];
        let nslots = f.nslots as usize;
        // `call` checks the room first, so a refusal past the budget is the same.
        if !self.room_for_call(nslots) {
            return Err(self.call_refusal(func));
        }
        let top = self.frames.index as usize;
        let fr = self.frames.data[top].value;
        debug_assert_eq!(
            fr.func, func,
            "a tail jump runs in its own function's frame"
        );
        let rounds = fr.counts.rounds;
        if rounds == UNCOUNTED
            || if crossing {
                fr.counts.segments >= self.limits.segments
            } else {
                rounds >= self.limits.rounds
            }
        {
            return self.tail_jump_fallback(pc, func, level, nargs, crossing);
        }
        if !self.frames.top_free() {
            if !self.forks.is_empty() {
                self.drop_dead_forks();
            }
            if !self.frames.top_free() {
                return self.tail_jump_fallback(pc, func, level, nargs, crossing);
            }
        }
        // `call` would push the successor at `max(index, limit) + 1` once the frame is popped:
        // here, unless the frame sits above a gap the stack left.
        let below = self.frames.data[top].next as isize;
        if (below.max(self.frames.limit) + 1) as usize != top {
            return self.tail_jump_fallback(pc, func, level, nargs, crossing);
        }
        if self.frames.data.len() != top + 1 {
            self.frames.data.truncate(top + 1);
        }
        self.frames.data[top].value.counts = if crossing {
            fr.counts.next_segment(fr.counts.segments + 1)
        } else {
            fr.counts.next_round(rounds + 1)
        };
        let base = fr.base as usize;
        let end = base + nslots;
        if self.slots.len() > end {
            truncate_slots_fast(&mut self.slots, end);
        }
        let n = nargs as usize;
        if n == 0 {
            for i in 0..nslots {
                set_slot_val(&mut self.slots[base + i], V::null());
            }
            // The input, which `call` pops and pushes again: where it is already when nothing lies
            // above it and it lies where the push would put it.
            let i = self.data.index;
            let next = self.data.data[i as usize].next as isize;
            if self.data.data.len() != i as usize + 1 || next.max(self.data.limit) + 1 != i {
                let input = self.data.pop();
                self.push(input)?;
            }
        } else if n == 1 {
            if let Some(arg0) = self.try_pop_one_value_arg() {
                set_slot_val(&mut self.slots[base], arg0);
                for i in 1..nslots {
                    set_slot_val(&mut self.slots[base + i], V::null());
                }
            } else {
                let input = self.data.pop();
                let arg0 = self.data.pop();
                set_slot_val(&mut self.slots[base], arg0);
                for i in 1..nslots {
                    set_slot_val(&mut self.slots[base + i], V::null());
                }
                self.push(input)?;
            }
        } else {
            let input = self.data.pop();
            for i in (0..n).rev() {
                let v = self.data.pop();
                set_slot_val(&mut self.slots[base + i], v);
            }
            for i in n..nslots {
                set_slot_val(&mut self.slots[base + i], V::null());
            }
            self.push(input)?;
        }
        Ok(Flow::Next(f.entry))
    }

    /// Drop the fork points at the top that are dead: ones a backtrack would pass without
    /// resuming any code and without changing what it carries. So a loop whose round left them
    /// does not keep a frame per round: an update `. + 1, empty`, `x // d` once `x` gave a truthy
    /// output, a finished `try` or label (`try (. + 1) catch 0`, `label $x | . + 1`), or
    /// `first(. + 1, 0)`, whose `break` ends its label. The shipped evaluators run these loops in
    /// constant memory too, stepping in place a round whose update answers once.
    ///
    /// A backtrack reaches the fork points at the top either with no error, when a later output
    /// is asked for, or with an error the code above them raises later. Read by
    /// [`Vm::backtrack`]'s arms, a run of fork points is dead when both come out of it as they
    /// went in, with no code resumed:
    /// - With no error, a `FORK` resuming at a `BACKTRACK`, at `//`'s check of a `found` slot
    ///   that is set, or at a `break` passes, the last raising the break through the fork points
    ///   below; `TRY_END` and a `try` pass.
    /// - An error, the break included, passes a `FORK`, `EACH`, `RANGE` or a leaf's outputs;
    ///   `TRY_END` wraps it and a `try` unwraps it again. A `try` it reaches unwrapped catches
    ///   it, or swallows it (no `catch`), or stops it (a label's own break).
    ///
    /// For an error raised later that last is a change, so a `try` is passed only with its
    /// `TRY_END` above it in the run: a `try` or label whose body has finished. For the break,
    /// its own label's `try` ending it, or a `try` without `catch` swallowing it, is the end the
    /// backtrack would reach. The longest run after which both readings are clean (no break in
    /// flight, every `TRY_END` unwrapped) is dropped, and the watermarks are lowered to what its
    /// lowest fork point saved: the state a backtrack through it would reach.
    #[cold]
    #[inline(never)]
    fn drop_dead_forks(&mut self) {
        #[cfg(test)]
        if !self.drops {
            return;
        }
        // The `TRY_END`s an error raised later has passed and no `try` has unwrapped.
        let mut wraps = 0u32;
        // The break a backtrack with no error raises on its way down: its label's id, and the
        // `TRY_END`s it has passed and no `try` has unwrapped.
        let mut raised: Option<(u64, u32)> = None;
        let mut cut = self.forks.len();
        for i in (0..self.forks.len()).rev() {
            let fork = &self.forks[i];
            match fork.kind {
                Kind::TryEnd => wraps += 1,
                Kind::Try(_) if wraps > 0 => wraps -= 1,
                // A `?//` alternative is retried by any error raised later, wrapped or not, and
                // its variables are set back to `null` on the way back: neither is dead.
                Kind::Try(_) | Kind::Alt(_) | Kind::Unbind(_) => break,
                _ => {}
            }
            match (&fork.kind, raised) {
                (Kind::Branch(at), None) => match self.code.insns[*at] {
                    Insn::Backtrack => {}
                    Insn::JumpIfSet(s, t)
                        if matches!(self.code.insns[t], Insn::Backtrack)
                            && matches!(self.slot_of(fork, 0, s), Some(Slot::Val(v)) if v.as_owned().is_some_and(truthy)) =>
                        {}
                    Insn::Break(level, idx) => {
                        match self.slot_of(fork, level, idx).and_then(|slot| match slot {
                            Slot::Val(v) => v.as_owned(),
                            _ => None,
                        }) {
                            Some(OwnedValue::Int(id)) => raised = Some((*id as u64, 0)),
                            _ => break,
                        }
                    }
                    _ => break,
                },
                (
                    Kind::Each { .. }
                    | Kind::EachNode { .. }
                    | Kind::EachMembers { .. }
                    | Kind::Range { .. }
                    | Kind::Inputs(_)
                    | Kind::Values { .. }
                    | Kind::TrackedValues { .. }
                    | Kind::Paths { .. }
                    | Kind::DocPaths { .. }
                    | Kind::Chain { .. }
                    | Kind::Descend { .. },
                    None,
                ) => break,
                (_, None) => {}
                (Kind::TryEnd, Some((id, n))) => raised = Some((id, n + 1)),
                (Kind::Try(_), Some((id, n))) if n > 0 => raised = Some((id, n - 1)),
                (Kind::Try(Handler::None), Some(_)) => raised = None,
                (Kind::Try(Handler::Label { id: own, .. }), Some((id, _))) => {
                    if *own == id {
                        raised = None;
                    }
                }
                (Kind::Try(Handler::Code(_)), Some(_)) => break,
                (_, Some(_)) => {}
            }
            if wraps == 0 && raised.is_none() {
                cut = i;
            }
        }
        if let Some(fork) = self.forks.get(cut) {
            let (data, frames) = (fork.data.1, fork.frames.1);
            self.forks.truncate(cut);
            self.regs.truncate(cut);
            self.data.limit = data;
            self.frames.limit = frames;
        }
    }

    /// The slot `idx` of the frame `level` static links out from the one `fork` resumes in, as
    /// the instruction it resumes at would read it ([`Vm::slot`]), if there is one.
    fn slot_of(&self, fork: &Fork<V>, level: u16, idx: u16) -> Option<&Slot<V>> {
        let mut f = fork.frames.0;
        for _ in 0..level {
            f = self.frames.data.get(usize::try_from(f).ok()?)?.value.env as isize;
        }
        let base = self.frames.data.get(usize::try_from(f).ok()?)?.value.base as usize;
        self.slots.get(base + idx as usize)
    }

    /// The refusal of a call to `func` whose frame does not fit: named for it, or for the
    /// innermost user definition when it is a closure or a prelude definition.
    #[cold]
    #[inline(never)]
    fn call_refusal(&self, func: u32) -> Raise {
        if self.memory_over {
            return memory_refusal();
        }
        let f = &self.code.funcs[func as usize];
        if f.name.is_empty() || f.prelude {
            self.current_def()
        } else {
            refusal(&f.name, f.arity)
        }
    }

    /// `frame_pop` of the top frame alone, for a tail call: its `exit` passes to the callee.
    #[inline(always)]
    fn pop_top_frame(&mut self) -> FrameRec {
        let i = self.frames.index as usize;
        let free = self.frames.top_free();
        let fr = self.frames.data[i].value;
        self.frames.index = self.frames.data[i].next as isize;
        if free {
            truncate_slots_fast(&mut self.slots, fr.base as usize);
            self.frames.data.truncate(i);
        }
        fr
    }

    /// The loop counts of the frame a call to `func` pushes ([`Counts`]), or a refusal past
    /// them; `None` ends an uncounted `repeat` past `MAX_EMPTY_REPEAT_ROUNDS` empty rounds.
    ///
    /// A tail call to the caller's own definition, to one it is nested in (a wrapper, the other
    /// half of a mutual recursion) or to one declared in it is the next round of the caller's
    /// loop: it inherits the loop's counts and is charged a round against `MAX_LOOP_ROUNDS`, as
    /// the shipped tail loop and `until`/`while` charge it, `BOUND_ROUND_WEIGHT` rounds for a
    /// definition that declares definitions of its own, as the shipped loop charges a round
    /// that binds a body. A tail call to a closure is part of the round it is in, and one to any
    /// other definition (a helper) starts a loop of its own, whose outputs are still charged to
    /// the caller's loop, as the shipped loop counts a helper's outputs in a comma in front of
    /// its call. A loop never runs through a closure (a closure argument makes its call an
    /// ordinary one). An ordinary call starts a loop of its own ([`Vm::loop_start`]).
    ///
    /// A round whose call is `crossing` a stage (#8060) is charged as a segment instead, against
    /// `MAX_LOOP_SEGMENTS`, with the same weight and the same refusal, and starts the loop's
    /// round count again: the shipped tail loop nests at such a stage, and the nested call runs
    /// a loop with a count of its own.
    fn loop_counts(
        &self,
        func: u32,
        tail: Tail,
        declared: bool,
        crossing: bool,
    ) -> Result<Option<Counts>, Raise> {
        let funcs = &self.code.funcs;
        let f = &funcs[func as usize];
        if tail == Tail::No || (tail == Tail::Keep && f.loop_name.is_some()) {
            return Ok(Some(self.loop_start(func)));
        }
        let top = self.frames.index;
        let caller = self.frames.data[top as usize].value;
        let c = caller.counts;
        let caller_named = !funcs[caller.func as usize].name.is_empty();
        // Where the outputs of a frame that is not one of the loop's rounds go.
        let owner = if c.owner >= 0 || !caller_named {
            c.owner
        } else if self.frames.top_free() {
            -1
        } else {
            top as i32
        };
        if f.name.is_empty() {
            return Ok(Some(Counts { owner, ..c }));
        }
        if c.rounds == UNCOUNTED {
            if f.loop_name == Some("repeat") {
                let empty = if c.emitted & HEARD == 0 {
                    (c.emitted & !QUIET) + 1
                } else {
                    0
                };
                if empty as usize >= MAX_EMPTY_REPEAT_ROUNDS {
                    return Ok(None);
                }
                return Ok(Some(Counts {
                    emitted: QUIET | empty,
                    owner: -1,
                    ..c
                }));
            }
        } else if caller_named
            && ((tail == Tail::Keep && declared)
                || caller.func == func
                || self.in_static_chain(func))
        {
            let weight = if f.binds {
                BOUND_ROUND_WEIGHT as u32
            } else {
                1
            };
            if crossing {
                let segments = c.segments + weight;
                if segments > self.limits.segments {
                    return Err(self.loop_refusal(c.entry()));
                }
                return Ok(Some(c.next_segment(segments)));
            }
            let rounds = c.rounds + weight;
            if rounds > self.limits.rounds {
                return Err(self.loop_refusal(c.entry()));
            }
            return Ok(Some(c.next_round(rounds)));
        }
        // The call that enters a loop is not one of its rounds, as the shipped tail loop
        // counts: `def f: if . >= 16777216 then . else . + 1 | f end; 0 | f` answers. Its
        // outputs are counted from the start all the same ([`COUNTED`]).
        Ok(Some(Counts {
            owner: if owner < 0 { COUNTED } else { owner },
            ..Counts::fresh(func)
        }))
    }

    /// The counts of a loop that starts at `func`. Four prelude loops start with the shipped
    /// evaluators' own caps, counting the round that starts here, as they count it: `until` and
    /// `while` with `MAX_LOOP_ROUNDS` rounds, `range/3`'s `while` with `MAX_RANGE_TOTAL`, an
    /// eager `repeat` with `MAX_REPEAT_ROUNDS` rounds and `REPEAT_WIDTH_BUDGET` outputs, and one a
    /// consumer can stop with neither ([`UNCOUNTED`]).
    fn loop_start(&self, func: u32) -> Counts {
        let f = &self.code.funcs[func as usize];
        let limits = self.limits;
        let start = |cap: usize| limits.rounds.saturating_sub(cap as u32).saturating_add(1);
        match f.loop_name {
            None => Counts::fresh(func),
            Some("repeat") if self.repeat_is_eager() => Counts {
                rounds: start(MAX_REPEAT_ROUNDS),
                emitted: limits
                    .outputs
                    .saturating_sub(REPEAT_WIDTH_BUDGET as u32 - 1),
                ..Counts::fresh(func)
            },
            Some("repeat") => Counts {
                rounds: UNCOUNTED,
                emitted: QUIET,
                ..Counts::fresh(func)
            },
            // Its rounds reach the cap at the round that would output the number past
            // `MAX_RANGE_TOTAL`, which `charge_output` refuses; a round whose condition fails
            // (the one after the last number) is not refused, as the shipped `range` does not
            // count it. Every output takes that path ([`QUIET`]).
            Some("range") => Counts {
                rounds: limits.rounds.saturating_sub(limits.range as u32),
                emitted: QUIET,
                ..Counts::fresh(func)
            },
            Some(_) => Counts {
                rounds: 1,
                ..Counts::fresh(func)
            },
        }
    }

    /// Whether the current frame, or one it is nested in, runs `func`.
    fn in_static_chain(&self, func: u32) -> bool {
        let mut f = self.frames.index;
        while f >= 0 {
            let frame = self.frames.data[f as usize].value;
            if frame.func == func {
                return true;
            }
            f = frame.env as isize;
        }
        false
    }

    /// `stack_restore` and the `ON_BACKTRACK` arms: the address to resume at, `None` when no
    /// fork point is left and nothing is raised.
    #[inline(never)]
    fn backtrack(&mut self, mut err: Option<Raise>) -> Result<Option<usize>, Raise> {
        loop {
            let Some(fork) = self.forks.pop() else {
                return match err {
                    Some(raise) => Err(raise),
                    None => Ok(None),
                };
            };
            if let Some(reg) = self.regs.pop() {
                // `stack_restore`: the register the fork point saved (#7977 step 8).
                self.reg = reg;
            }
            // Nothing past an uncatchable raise runs: drop the rest at once.
            if matches!(
                err,
                Some(Raise::Fatal(_) | Raise::Halt(_) | Raise::Stop | Raise::Unsupported(_))
            ) {
                self.forks.clear();
                self.regs.clear();
                return Err(err.take().unwrap_or(Raise::Stop));
            }
            self.data.restore(fork.data);
            self.frames.restore(fork.frames);
            self.slots.truncate(fork.slots);
            match fork.kind {
                Kind::Branch(at) => {
                    if err.is_none() {
                        return Ok(Some(at));
                    }
                    if self.collected != 0 {
                        // A collector an error or a `break` leaves: its fork point would have
                        // resumed its `LOAD_ACC`, in the frame now restored (#8241).
                        if let Insn::LoadAcc(s) = self.code.insns[at] {
                            let slot = self.slot_at(0, s);
                            self.drop_charge(slot);
                        }
                    }
                }
                Kind::TryEnd => {
                    // Wrap the error, so the matching `try` does not catch it.
                    if let Some(raise) = err.take() {
                        err = Some(Raise::Wrapped(Box::new(raise)));
                    }
                }
                Kind::Try(handler) => match err.take() {
                    None => {}
                    Some(Raise::Wrapped(inner)) => err = Some(*inner),
                    Some(raise) if raise.is_error() => match handler {
                        Handler::None => {}
                        Handler::Code(at) => {
                            self.data.pop();
                            self.push_owned(caught(raise))?;
                            return Ok(Some(at));
                        }
                        Handler::Label { id, .. } => {
                            let mine = match &raise {
                                Raise::Break(n) => *n == id,
                                Raise::Error(e) => is_label_payload(e, id),
                                _ => false,
                            };
                            if !mine {
                                err = Some(raise);
                            }
                        }
                    },
                    Some(other) => err = Some(other),
                },
                Kind::Alt(at) => match err.take() {
                    None => {}
                    Some(raise) if raise.retries_alternative() => return Ok(Some(at)),
                    Some(other) => err = Some(other),
                },
                Kind::Unbind(at) => {
                    if let Some(slot) = self.slots.get_mut(at) {
                        *slot = Slot::Val(V::null());
                    }
                }
                Kind::Each {
                    container,
                    parent,
                    next,
                    resume,
                } => {
                    if err.is_none() {
                        let v = element(&container, next);
                        let key = (self.reg.tracking() || parent.is_some())
                            .then(|| self.element_key(&container, next));
                        if next + 1 < length(&container) {
                            self.fork(Kind::Each {
                                container,
                                parent: parent.clone(),
                                next: next + 1,
                                resume,
                            })?;
                        }
                        if self.reg.tracking() {
                            // `path_append` after `stack_save`: the fork point keeps the register
                            // at `EACH`'s entry (#7977 step 8).
                            self.track(key.clone().expect("computed above"), v.clone());
                        }
                        if let Some(parent) = parent {
                            self.push(V::step(v, parent, key.expect("computed above")))?;
                        } else {
                            self.push_owned(v)?;
                        }
                        return Ok(Some(resume));
                    }
                }
                Kind::EachNode {
                    array,
                    elem,
                    index,
                    resume,
                } => {
                    if err.is_none() {
                        match self.next_node_element(array, elem, index, resume) {
                            Ok(true) => return Ok(Some(resume)),
                            Ok(false) => {}
                            Err(raise) => err = Some(raise),
                        }
                    }
                }
                Kind::EachMembers {
                    mut members,
                    resume,
                } => {
                    if err.is_none() {
                        if let Some(member) = members.next() {
                            match self.next_member(member, members, resume) {
                                Ok(()) => return Ok(Some(resume)),
                                Err(raise) => err = Some(raise),
                            }
                        }
                    }
                }
                Kind::Range {
                    cur,
                    max,
                    made,
                    resume,
                } => {
                    if err.is_none() {
                        // The shipped `range`'s cap (#5292): past `MAX_RANGE_TOTAL` numbers.
                        if made >= self.limits.range {
                            return Err(Raise::Fatal(range_max_exceeded_error()));
                        }
                        if cur + 1.0 < max || cur.is_nan() || max.is_nan() {
                            self.fork(Kind::Range {
                                cur: cur + 1.0,
                                max,
                                made: made + 1,
                                resume,
                            })?;
                        }
                        self.push_owned(number_owned(cur))?;
                        return Ok(Some(resume));
                    }
                }
                Kind::Inputs(resume) => {
                    if err.is_none() {
                        match self.next_input(resume) {
                            Ok(Flow::Next(at)) => return Ok(Some(at)),
                            Ok(_) => {}
                            Err(raise) => err = Some(raise),
                        }
                    }
                }
                Kind::Values {
                    mut vals,
                    end,
                    resume,
                } => {
                    if err.is_none() {
                        match vals.next() {
                            Some(v) => {
                                if vals.len() > 0 || end.is_some() {
                                    self.fork(Kind::Values { vals, end, resume })?;
                                }
                                self.push(v)?;
                                return Ok(Some(resume));
                            }
                            None => err = end,
                        }
                    }
                }
                Kind::TrackedValues {
                    mut vals,
                    end,
                    resume,
                } => {
                    if err.is_none() {
                        match vals.next() {
                            Some((v, reg)) => {
                                if vals.len() > 0 || end.is_some() {
                                    self.fork(Kind::TrackedValues { vals, end, resume })?;
                                }
                                self.reg = reg;
                                self.push_owned(v)?;
                                return Ok(Some(resume));
                            }
                            None => err = end,
                        }
                    }
                }
                Kind::Paths { walk, resume } => {
                    if err.is_none() {
                        self.check_clock()?;
                        if let Flow::Next(at) = self.walk_paths(walk, resume)? {
                            return Ok(Some(at));
                        }
                    }
                }
                Kind::DocPaths { walk, resume } => {
                    if err.is_none() {
                        self.check_clock()?;
                        if let Flow::Next(at) = self.step_doc_walk_paths(walk, resume)? {
                            return Ok(Some(at));
                        }
                    }
                }
                Kind::Chain { walk, resume } => {
                    if err.is_none() {
                        self.check_clock()?;
                        match self.step_chain(walk, resume) {
                            Ok(Flow::Next(at)) => return Ok(Some(at)),
                            Ok(Flow::Back) => {}
                            // patchcov: coverage tolerate-line reason="unreachable: step_chain never returns Flow::Stop"
                            Ok(Flow::Stop) => return Ok(None),
                            Err(raise) => err = Some(raise),
                        }
                    }
                }
                Kind::Descend { mut walk, resume } => {
                    if err.is_none() {
                        self.check_clock()?;
                        if let Some(node) = walk.next() {
                            if walk.more() {
                                self.fork(Kind::Descend { walk, resume })?;
                            }
                            self.push_owned(node)?;
                            return Ok(Some(resume));
                        }
                    }
                }
            }
        }
    }
}

/// Whether `program` holds a `def` whose body calls it by name and arity: the programs the
/// machine is for. A program without one keeps the shipped route, so the machine changes
/// nothing for it, unless [`reads_alternation_slot`] finds it (#8213).
fn self_recursive(program: &Expr) -> bool {
    any_subexpr(program, &mut |e| match e {
        Expr::FuncDef {
            name, params, body, ..
        } => any_subexpr(body, &mut |m| {
            matches!(m, Expr::FuncCall { name: n, args, .. }
                if n == name && args.len() == params.len())
        }),
        _ => false,
    })
}

/// Whether the machine is asked for `program` in `mode`: it holds a recursive `def`, or it is a
/// jq-mode program whose `?//` reads the chain's shared slot (#8213). yq's lexer rejects `?//`
/// (yq v4.53.3), and `succinctly yq` does not parse it even under `--jq-extensions`, so the
/// second reason is jq mode's alone.
fn wanted(program: &Expr, mode: EvalTag) -> bool {
    self_recursive(program) || (mode == EvalTag::Jq && reads_alternation_slot(program))
}

/// What the router's own walk of a program noted for [`wanted`] (#8315): whether it holds a `def`,
/// and a `?//` chain of two or more patterns. A program with neither is not wanted, so the common
/// program pays no walk of its own for the decision, and the rule walks again only for what the
/// program holds ([`decide_noted`]).
#[derive(Clone, Copy, Default)]
pub(super) struct Wants {
    defs: bool,
    chains: bool,
}

impl Wants {
    /// Note node `e`.
    #[inline]
    pub(super) fn note(&mut self, e: &Expr) {
        match e {
            Expr::FuncDef { .. } => self.defs = true,
            Expr::AsPattern { patterns, .. }
            | Expr::Reduce { patterns, .. }
            | Expr::Foreach { patterns, .. } => self.chains |= patterns.len() > 1,
            _ => {}
        }
    }

    /// Whether the walk saw any `?//` destructuring alternation chain (#8643).
    #[inline]
    pub(super) fn chains(self) -> bool {
        self.chains
    }
}

/// Whether `program` holds a `?//` chain (a pattern with alternatives, in `as`, `reduce` or
/// `foreach`) in one of whose patterns a computed key reads a variable that some pattern of the
/// chain binds (#8213): `{a: $x, ($x): $v} ?// $z`, `{($x): $y, a: $x} ?// $x`.
///
/// jq gives every variable of a chain one slot (`bind_alternation_matchers`), set to `null` before
/// the first pattern and in scope in every pattern's keys, so such a key reads the slot: what this
/// pass of the chain stored before it, or `null`, never an outer binding of the name. The shipped
/// evaluators bind a pattern's variables by substitution, as a plain `as` does, and have no slot,
/// so they answer these programs differently; the machine has the slot and answers as jq. A key
/// that reads none of the chain's names, and a chain without computed keys, reads the same on
/// every evaluator, so those programs keep their route.
///
/// Conservative: any `$name` under a key counts, even one an `as` inside the key binds anew.
/// A lone pattern is not a chain: jq rejects a key naming its own variable, as the resolver does.
fn reads_alternation_slot(program: &Expr) -> bool {
    any_subexpr(program, &mut needs_alternation_slots)
}

/// Whether `e` is a `?//` chain the shipped evaluators cannot answer as jq does: one of whose keys
/// reads its own variables ([`reads_own_slot`], #8213), or one with a `//`, `reduce` or `foreach`
/// in a computed key of a pattern but the last ([`forks_in_alternative_key`], #8309).
pub(super) fn needs_alternation_slots(e: &Expr) -> bool {
    reads_own_slot(e) || forks_in_alternative_key(e)
}

/// Whether `e` is a `?//` chain with a `//`, `reduce` or `foreach` in a computed key of a pattern
/// but the last (#8309).
///
/// `gen_destructure_alt` rewrites every `STOREV` in the block of such a pattern to `STOREVN`, a
/// store a backtrack undoes by setting the variable back to `null`. Those include the stores jq
/// compiles inline for a `//` (its `found` flag), a `reduce` (its accumulator) and a `foreach`
/// (its state), so a key holding one answers what jq's own fork handling makes of it: `//` runs
/// its right side after every output of its left, a `reduce` ends in `null` and a `foreach` runs
/// every item after the first from `null`. The shipped evaluators run those constructs as the
/// manual says, so these programs go to the machine, which compiles the stores as jq does.
/// Conservative: a `//` under a closure of the key counts too, which jq's rewrite does not reach.
fn forks_in_alternative_key(e: &Expr) -> bool {
    let (Expr::AsPattern { patterns, .. }
    | Expr::Reduce { patterns, .. }
    | Expr::Foreach { patterns, .. }) = e
    else {
        return false;
    };
    let Some((_, alternatives)) = patterns.split_last() else {
        return false;
    };
    alternatives.iter().any(|p| {
        any_pattern_key(p, &mut |key| {
            any_subexpr(key, &mut |n| {
                matches!(
                    n,
                    Expr::Alternative(..) | Expr::Reduce { .. } | Expr::Foreach { .. }
                )
            })
        })
    })
}

/// Whether `e` itself is a `?//` chain one of whose keys reads one of its own variables: the node
/// [`reads_alternation_slot`] looks for, and what an argument of a builtin the machine runs as a
/// native leaf may not hold (`compile::needs_the_machine`), since that leaf runs on an evaluator
/// with no slot.
fn reads_own_slot(e: &Expr) -> bool {
    let mut read = Vec::new();
    slot_names_read(e, &mut read);
    !read.is_empty()
}

/// The names the `?//` chain `e` binds that a computed key of one of its patterns reads, added to
/// `out` once each; nothing when `e` is not a chain of two or more patterns.
fn slot_names_read(e: &Expr, out: &mut Vec<String>) {
    let (Expr::AsPattern { patterns, .. }
    | Expr::Reduce { patterns, .. }
    | Expr::Foreach { patterns, .. }) = e
    else {
        return;
    };
    if patterns.len() < 2 {
        return;
    }
    let mut names = Vec::new();
    for p in patterns {
        pattern_vars(p, &mut names);
    }
    for p in patterns {
        any_pattern_key(p, &mut |key| {
            any_subexpr(key, &mut |n| {
                if let Expr::Var(name) = n {
                    if names.contains(&name.as_str()) && !out.iter().any(|o| o == name) {
                        out.push(name.clone());
                    }
                }
                false
            })
        });
    }
}

/// Every name some `?//` chain of `program` binds and reads in one of its own patterns' keys
/// ([`slot_names_read`], #8213), once each: the names the CLI binds a named argument of with an
/// `as` instead of substituting it, since a substituted `$name` in such a key is no longer the
/// chain's to read.
pub(super) fn alternation_slot_names(program: &Expr) -> Vec<String> {
    let mut out = Vec::new();
    any_subexpr(program, &mut |e| {
        slot_names_read(e, &mut out);
        false
    });
    out
}

/// Whether the machine is on for this process ([`set_switched_on`]): on unless a caller turns it
/// off, in the library since #8315 as in the CLI since #7977 step 6. The library reads no
/// environment, and since #7977 step 11 the CLI keeps it on in jq mode
/// (`jq_runner/call_machine.rs`; `SUCCINCTLY_CALL_MACHINE=0` turned it off from #7961 to step 11).
static ON: AtomicBool = AtomicBool::new(true);

/// Whether the machine is on. Everything that could hand a program to the machine asks this
/// first, so with it off the machine costs one load per question and nothing else.
#[inline]
pub(super) fn switched_on() -> bool {
    #[cfg(test)]
    if OFF_ON_THIS_THREAD.with(core::cell::Cell::get) {
        return false;
    }
    ON.load(Ordering::Relaxed)
}

#[cfg(test)]
std::thread_local! {
    /// Whether [`machine_off_here`] turned the machine off on this thread.
    static OFF_ON_THIS_THREAD: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// Turn the call machine off on this thread until the guard drops, for a unit test that pins what
/// the shipped evaluators do with a recursive program (their recursion rules, their copies): the
/// machine is on by default in the library since #8315, and the process-wide switch would move
/// under the other tests running at the same time. A test that spawns a thread takes the guard
/// on that thread.
#[cfg(test)]
pub(crate) fn machine_off_here() -> MachineOffHere {
    MachineOffHere(OFF_ON_THIS_THREAD.with(|off| off.replace(true)))
}

/// [`machine_off_here`]'s guard: it puts this thread's setting back when it drops.
#[cfg(test)]
#[must_use = "the machine is off only while the guard lives"]
pub(crate) struct MachineOffHere(bool);

#[cfg(test)]
impl Drop for MachineOffHere {
    fn drop(&mut self) {
        OFF_ON_THIS_THREAD.with(|off| off.set(self.0));
    }
}

/// Turn the machine on or off ([`super::set_call_machine`]).
pub(super) fn set_switched_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// Whether the machine takes yq-mode programs in this process ([`set_yq_switched_on`], #7977 step
/// 10). Off until a caller turns it on; `succinctly yq` turns it on for a run whose output carries
/// none of what a YAML document holds beside its values (`-o json`), since the machine's values are
/// owned and keep no comment, anchor or style.
static YQ_ON: AtomicBool = AtomicBool::new(false);

/// Whether the machine takes yq-mode programs. A yq-mode entry asks this first, so with it off the
/// machine costs that entry one load.
#[inline]
pub(super) fn yq_switched_on() -> bool {
    YQ_ON.load(Ordering::Relaxed)
}

/// Turn the machine on or off for yq-mode programs ([`super::set_call_machine_yq`]).
pub(super) fn set_yq_switched_on(on: bool) {
    YQ_ON.store(on, Ordering::Relaxed);
}

/// The entries past [`FREE_ENTRIES`] a run's collectors may hold in code that tracks paths
/// ([`Limits::collected`]): [`COLLECTED_ENTRIES`] unless a caller set another number
/// ([`super::set_call_machine_collected_entries`]), as the tests do to drive the bound without
/// filling gigabytes.
static COLLECTED: AtomicUsize = AtomicUsize::new(COLLECTED_ENTRIES);

/// Set [`COLLECTED`] ([`super::set_call_machine_collected_entries`]).
pub(super) fn set_collected_entries(entries: usize) {
    COLLECTED.store(entries, Ordering::Relaxed);
}

/// The function told of each routing decision and each compilation while the machine is on
/// ([`super::observe_call_machine`]).
#[cfg(feature = "std")]
static OBSERVER: std::sync::Mutex<Option<fn(CallMachineEvent)>> = std::sync::Mutex::new(None);

/// Whether an observer is installed: [`note`] takes [`OBSERVER`]'s lock only then, since an
/// in-process caller that installs none decides once per call (#8315).
#[cfg(feature = "std")]
static OBSERVED: AtomicBool = AtomicBool::new(false);

/// Install `observer` ([`super::observe_call_machine`]).
#[cfg(feature = "std")]
pub(super) fn set_observer(observer: Option<fn(CallMachineEvent)>) {
    if let Ok(mut slot) = OBSERVER.lock() {
        *slot = observer;
        OBSERVED.store(observer.is_some(), Ordering::Relaxed);
    }
}

/// The routing rule: a program with a self-recursive `def` ([`self_recursive`]), or in jq mode one
/// whose `?//` chain has a key reading the chain's slot ([`reads_alternation_slot`], #8213), whose
/// every node [`compile`] accepts (it declines what the path-mode interpreter declines, and the
/// prelude bodies that reach a C helper with a closure argument), answered with its code. The
/// compiler is the decliner, so there is one definition of what the machine runs.
///
/// A run whose route is pinned (`pin_route`) decides once, as its route is pinned, and keeps the
/// code with the pin for its documents; a program that is not pinned is decided per call.
///
/// Callers ask [`switched_on`] first: this compiles the program.
#[cold]
#[inline(never)]
pub(super) fn decide(program: &Expr) -> Option<Compiled> {
    decide_in(program, EvalTag::Jq)
}

/// [`decide`] for a program of the mode `mode` (#7977 step 10): the code is compiled in that mode
/// ([`compile::Code::mode`]), whose control-flow rules the compiler reads ([`rules::Rules`]).
#[cold]
#[inline(never)]
pub(super) fn decide_in(program: &Expr, mode: EvalTag) -> Option<Compiled> {
    decide_if(program, mode, wanted(program, mode), None)
}

/// [`decide`] for a program whose walk noted `wants` ([`Wants`], #8315) and `hints`
/// ([`CompileHints`], #8643): [`wanted`]'s two walks run only for what the program holds, and a
/// program that holds neither is declined at once.
pub(super) fn decide_noted(program: &Expr, wants: Wants, hints: CompileHints) -> Option<Compiled> {
    if !wants.defs && !wants.chains {
        note(CallMachineEvent::Declined);
        return None;
    }
    decide_if(
        program,
        EvalTag::Jq,
        (wants.defs && self_recursive(program))
            || (wants.chains && reads_alternation_slot(program)),
        Some(hints),
    )
}

/// [`decide_in`], `wanted` already asked.
#[cold]
#[inline(never)]
fn decide_if(
    program: &Expr,
    mode: EvalTag,
    wanted: bool,
    hints: Option<CompileHints>,
) -> Option<Compiled> {
    let code = if wanted {
        with_prelude(|prelude| match hints {
            Some(h) => compile::compile_noted(prelude, mode, program, h).ok(),
            None => compile::compile(&Interp::in_mode(prelude, mode), program).ok(),
        })
    } else {
        None
    };
    note(if code.is_some() {
        CallMachineEvent::Taken
    } else {
        CallMachineEvent::Declined
    });
    code.map(|code| Compiled {
        code,
        keys: hands_out_keys(program),
        spare: core::cell::Cell::default(),
        doc_spare: core::cell::Cell::default(),
    })
}

/// The machine's code for `program` as a program of its own over a value, outside the router's
/// rule (#7946): for the re-index bridge's shared values ([`super::shared_value_code`]). Nothing
/// is noted, since no route was decided: the program's route is the shipped evaluator's.
#[cold]
#[inline(never)]
pub(super) fn compile_for_value(program: &Expr, outer_labels: &[String]) -> Option<Compiled> {
    let code = with_prelude(|prelude| {
        compile::compile_for_value(
            &Interp::in_mode(prelude, EvalTag::Jq),
            program,
            outer_labels,
        )
        .ok()
    })?;
    Some(Compiled {
        code,
        keys: hands_out_keys(program),
        spare: core::cell::Cell::default(),
        doc_spare: core::cell::Cell::default(),
    })
}

/// Tell the observer, if one is installed, of a decision, a compilation or a run over a document.
pub(super) fn note(event: CallMachineEvent) {
    #[cfg(feature = "std")]
    if OBSERVED.load(Ordering::Relaxed) {
        if let Some(observer) = OBSERVER.lock().ok().and_then(|slot| *slot) {
            observer(event);
        }
    }
    #[cfg(not(feature = "std"))]
    let _ = event;
}

/// Run `program` on `input`, a document, on the machine whether or not it holds a recursive `def`
/// (the router's rule), or say why the compiler declines it: for the tests that hold the machine
/// to the path-mode interpreter's corpus (#7977 step 8). `leaves: false` is step 1's narrow leaf
/// rule, under which the machine runs every `.[]`, `range`, `[...]` and `reduce` itself.
#[cfg(test)]
pub(super) fn run_forced(program: &Expr, input: OwnedValue, leaves: bool) -> Result<Run, String> {
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile_built(&it, program, true, true, leaves)?;
        let mut input = input;
        it.prepare(program, &mut input);
        let mut outputs = Vec::new();
        let calls = || {
            (
                INTERP_CALLS.with(Cell::get),
                super::super::eval::RESOLVER_DEF_CALLS.with(Cell::get),
            )
        };
        let before = calls();
        let result = if code.extensions {
            let mut vm = Vm::<DocVal>::new(&it, &code, SHIPPED);
            vm.exec(DocVal::Owned(input), &mut |v| {
                outputs.push(v.owned_value());
                true
            })
        } else {
            let mut vm = Vm::new(&it, &code, SHIPPED);
            vm.exec(input, &mut |v| {
                outputs.push(v);
                true
            })
        };
        // The acceptance of #7977 step 8: a program the machine runs reaches neither
        // `Interp`'s call path nor the resolver's `DefCall` arm, only call-free leaves.
        assert_eq!(calls(), before, "the machine reached a shipped call path");
        let outcome = match result {
            Ok(()) => Outcome::Done,
            Err(raise) => Interp::outcome(raise),
        };
        Ok(Run { outputs, outcome })
    })
}

#[cfg(test)]
std::thread_local! {
    /// The instructions [`Vm::step`] ran on this thread, by name, for the instruction test.
    static EXECUTED: core::cell::RefCell<alloc::collections::BTreeSet<&'static str>> =
        const { core::cell::RefCell::new(alloc::collections::BTreeSet::new()) };
}

#[cfg(test)]
std::thread_local! {
    /// The leaves of a cheap shape ([`compile::FastLeaf`]) answered on this thread, by
    /// [`fast_answer`], for the tests of #8221.
    static FAST_ANSWERS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    /// Whether the compiler leaves every leaf to the general path on this thread, so that a test
    /// can ask that no answer changes ([`compile::fast_leaf`]).
    static NO_FAST_LEAVES: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
    /// The paths a walking `paths` leaf built on this thread ([`Vm::walk_paths`]), for the tests
    /// of #8357 that the walk builds a path only when its consumer asks for one.
    static PATHS_WALKED: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests;
