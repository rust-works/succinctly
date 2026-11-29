//! The CPU's own counter, for the call machine's clock at the end of a leaf (#8064): read in an
//! instruction, where `std::time::Instant::now` costs about a hundred (macOS's `clock_gettime`),
//! so a leaf, which can be cheap, pays next to nothing for it. It is only a filter in front of
//! `Instant`: when the counter has advanced by about a millisecond, `Instant` decides, so a
//! counter that runs fast, slow or not at all costs at most a few `Instant` reads more or less.

#![allow(unsafe_code)] // reading the CPU's counter: `mrs` of `cntvct_el0` on ARM64, `rdtsc` on x86_64

/// The counter now: ARM64's virtual count (`cntvct_el0`, readable at EL0 on Linux and macOS),
/// x86_64's time-stamp counter, else 0.
#[inline(always)]
pub(super) fn now() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let count: u64;
        // SAFETY: `cntvct_el0` is readable at EL0 on every ARM64 target the crate builds for
        // (Linux and macOS enable it for their own clocks); the read touches no memory.
        unsafe {
            core::arch::asm!("mrs {}, cntvct_el0", out(reg) count, options(nomem, nostack, preserves_flags));
        }
        count
    }
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: `rdtsc` is in every x86_64 CPU; it reads the time-stamp counter and nothing else.
        unsafe { core::arch::x86_64::_rdtsc() }
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        0
    }
}

/// The counter's ticks in about a millisecond: ARM64's frequency (`cntfrq_el0`) over 1,000;
/// on x86_64 a million, as an invariant time-stamp counter runs at 1 GHz or more; elsewhere 0,
/// so that every leaf asks `Instant`.
pub(super) fn per_millisecond() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let frequency: u64;
        // SAFETY: `cntfrq_el0` is readable at EL0 wherever `cntvct_el0` is; no memory is touched.
        unsafe {
            core::arch::asm!("mrs {}, cntfrq_el0", out(reg) frequency, options(nomem, nostack, preserves_flags));
        }
        frequency / 1000
    }
    #[cfg(target_arch = "x86_64")]
    {
        1_000_000
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        0
    }
}
