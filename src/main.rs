//! The `succinctly` binary: the CLI lives in the library as `succinctly::cli` (#7384).

/// #8061: on macOS a block of 8 MiB or more gets pages of its own, so freeing it returns them
/// to the system instead of to the allocator's cache. See `src/large_alloc.rs`.
#[cfg(target_os = "macos")]
mod large_alloc;

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOCATOR: large_alloc::LargeAlloc = large_alloc::LargeAlloc;

fn main() -> anyhow::Result<()> {
    succinctly::cli::main()
}
