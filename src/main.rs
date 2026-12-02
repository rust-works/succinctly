//! The `succinctly` binary: the CLI lives in the library as `succinctly::cli` (#7384).

/// #8061: on macOS a large block grows by a fresh allocation, not by `realloc`, whose moved-out
/// regions the allocator keeps resident. See `src/bin/succinctly/large_realloc.rs`.
#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOCATOR: succinctly::cli::large_realloc::FreshLargeRealloc =
    succinctly::cli::large_realloc::FreshLargeRealloc;

fn main() -> anyhow::Result<()> {
    succinctly::cli::main()
}
