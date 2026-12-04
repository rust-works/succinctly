//! The `succinctly` binary: the CLI lives in the library as `succinctly::cli` (#7384).

// #8061: on macOS a block of 8 MiB or more gets pages of its own, so freeing it returns them
// to the system instead of to the allocator's cache. See `src/large_alloc.rs`.
//
// A plain comment, not an outer `///` doc: an outer doc on a module is concatenated with its own
// `//!` docs and resolves its intra-doc links from this file's scope, so `large_alloc`'s links to
// its own items (`LARGE`, `CACHE_SLOTS`, ...) came out unresolved under `cargo doc --bin
// succinctly` (#8324).
#[cfg(target_os = "macos")]
mod large_alloc;

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOCATOR: large_alloc::LargeAlloc = large_alloc::LargeAlloc;

fn main() -> anyhow::Result<()> {
    succinctly::cli::main()
}
