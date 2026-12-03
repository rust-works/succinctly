# Cache and Memory Optimisation

[Home](../../) > [Docs](../) > [Optimizations](./) > Cache & Memory

Modern CPUs can process data far faster than memory can deliver it. Understanding the memory hierarchy is essential for high-performance code.

## Overview

| Level     | Size       | Latency      | Bandwidth     |
|-----------|------------|--------------|---------------|
| L1 Cache  | 32-64 KB   | ~4 cycles    | ~1 TB/s       |
| L2 Cache  | 256-512 KB | ~12 cycles   | ~500 GB/s     |
| L3 Cache  | 8-64 MB    | ~40 cycles   | ~200 GB/s     |
| RAM       | GBs        | ~100 cycles  | ~50-100 GB/s  |

**Key insight**: A cache miss can cost 100x more than a cache hit.

---

## Cache Line Alignment

### The Cache Line

CPUs transfer memory in fixed-size blocks called cache lines (typically 64 bytes).

**Problem**: Data spanning two cache lines causes two memory accesses:

```
Cache line 1:  [.......XXXX]  <- 4 bytes
Cache line 2:  [XXXX.......]  <- 4 bytes

// Reading one 8-byte struct crosses boundary = 2 cache misses
```

### Alignment in Rust

```rust
// Force 64-byte alignment
#[repr(C, align(64))]
struct CacheAligned {
    data: [u64; 8],  // Exactly one cache line
}

// Or use explicit layout
use std::alloc::{Layout, alloc, dealloc};

fn allocate_cache_aligned(count: usize) -> *mut u64 {
    let layout = Layout::from_size_align(
        count * std::mem::size_of::<u64>(),
        64  // Cache line size
    ).unwrap();
    unsafe { alloc(layout) as *mut u64 }
}
```

### Usage in Succinctly

```rust
// src/bits/rank.rs - Cache-aligned rank directory
const CACHE_LINE_SIZE: usize = 64;

struct CacheAlignedL1L2 {
    ptr: *mut u128,
    len: usize,
}

impl CacheAlignedL1L2 {
    fn new(len: usize) -> Self {
        let layout = Layout::from_size_align(
            len * 16,  // 16 bytes per entry
            CACHE_LINE_SIZE
        ).unwrap();
        // ...
    }
}
```

**Result**: 3-4% improvement on rank queries by ensuring L1+L2 entries don't cross cache lines.

---

## Data Layout

### Structure of Arrays (SoA) vs Array of Structures (AoS)

**AoS** (poor cache utilization when accessing single field):
```rust
struct Point { x: f64, y: f64, z: f64 }
let points: Vec<Point> = ...;

// Accessing all x values loads y and z too
for p in &points {
    process(p.x);  // Loads 24 bytes, uses 8
}
```

**SoA** (better for single-field access):
```rust
struct Points {
    x: Vec<f64>,
    y: Vec<f64>,
    z: Vec<f64>,
}

// Sequential access to x values only
for x in &points.x {
    process(*x);  // Loads 64 bytes, uses 64
}
```

### Packed Data Structures

Minimize memory footprint to improve cache utilization:

```rust
// src/bits/rank.rs - Pack 7 × 9-bit values into 128 bits
// Instead of 7 × 16-bit = 112 bits wasted
fn pack_l2_offsets(offsets: &[u16; 7]) -> u128 {
    let mut entry: u128 = 0;
    for (i, &offset) in offsets.iter().enumerate() {
        entry |= (offset as u128) << (32 + i * 9);
    }
    entry
}
```

**Layout**:
```
|  L1 (32 bits)  | L2[0] (9) | L2[1] (9) | ... | L2[6] (9) | padding |
```

---

## Memory Access Patterns

### Sequential Access

Best case - hardware prefetcher predicts and loads ahead:

```rust
// Excellent: Sequential iteration
let sum: u64 = data.iter().sum();

// Hardware prefetcher loads next cache lines automatically
```

**Bandwidth achieved**: Near theoretical maximum (50+ GB/s on modern systems).

### Strided Access

Regular but non-sequential - prefetcher can often handle:

```rust
// Good: Regular stride
for i in (0..len).step_by(8) {
    process(data[i]);
}
```

**Note**: Strides that are powers of 2 can cause cache set conflicts.

### Random Access

Worst case - each access likely misses cache:

```rust
// Poor: Random access
for &idx in random_indices {
    process(data[idx]);  // Cache miss likely
}
```

**Mitigation strategies**:
1. Sort indices before access
2. Batch operations to amortize misses
3. Use smaller data structures that fit in cache

### Usage in Succinctly

Dual select methods optimize for access pattern:

```rust
// src/bits/select.rs

// For random access: Binary search
fn ib_select1(&self, k: u64) -> Option<u64> {
    // O(log n) but each step may miss cache
    binary_search_select(k)
}

// For sequential access: Exponential search from hint
fn ib_select1_from(&self, k: u64, hint: usize) -> Option<u64> {
    // O(log d) where d = distance from hint
    // Sequential locality means cache hits
    exponential_search_from(k, hint)
}
```

**Result**: 3.1x faster sequential iteration, 1.39x faster random access.

---

## Prefetching

### Hardware Prefetching

Modern CPUs automatically prefetch for predictable patterns:

- **Streaming**: Sequential forward/backward access
- **Strided**: Regular power-of-2 strides
- **Next-line**: Always fetches adjacent cache line

**Key insight**: Hardware prefetcher is usually sufficient for sequential workloads.

### Software Prefetching

Hint to CPU to load data before it's needed:

```rust
use core::arch::x86_64::_mm_prefetch;

// Prefetch data that will be needed soon
unsafe {
    _mm_prefetch(ptr.add(64) as *const i8, _MM_HINT_T0);
}
```

**When useful**:
- Irregular access patterns prefetcher can't predict
- Large jumps between accesses
- Latency-critical code with known access order

**When NOT useful** (failed in succinctly):
- NEON prefetching for JSON parsing: 0% improvement
- Hardware prefetcher already handles sequential patterns

---

## Memory Bandwidth

### Bandwidth vs Latency

| Optimization Target | Technique                    |
|---------------------|------------------------------|
| Latency-bound       | Reduce cache misses          |
| Bandwidth-bound     | Process more data per access |

### Bandwidth Saturation

When bandwidth is the bottleneck, wider SIMD doesn't help:

```
AVX2 (32 bytes):  Process 32 bytes, wait for memory
AVX-512 (64 bytes): Process 64 bytes... still waiting for same memory
```

**This is why AVX-512 JSON parsing was 7-17% slower** - the workload was memory-bound.

### Reducing Memory Traffic

1. **Compute over load**: Calculate values instead of storing/loading them
2. **Compression**: Store data in fewer bits
3. **Lazy evaluation**: Only access data that's actually needed

---

## Cache-Oblivious Algorithms

Design algorithms that work well regardless of cache size.

### Principle

Recursively divide problem until subproblems fit in cache:

```rust
fn cache_oblivious_sum(data: &[u64]) -> u64 {
    if data.len() <= THRESHOLD {
        // Base case: fits in L1 cache
        data.iter().sum()
    } else {
        let mid = data.len() / 2;
        cache_oblivious_sum(&data[..mid]) + cache_oblivious_sum(&data[mid..])
    }
}
```

### B-tree vs Binary Tree

B-trees store multiple keys per node, improving cache utilization:

```
Binary tree: 1 key per node = 1 cache line per comparison
B-tree:      B keys per node = B comparisons per cache line
```

---

## Memory Allocation

### Allocation Cost

`malloc`/`free` have non-trivial overhead:
- System call potential
- Lock contention
- Fragmentation management

### Strategies

1. **Preallocate**: Reserve capacity upfront
   ```rust
   let mut vec = Vec::with_capacity(expected_size);
   ```

2. **Reuse buffers**: Don't allocate in hot loops
   ```rust
   let mut buffer = vec![0u8; CHUNK_SIZE];
   for chunk in data.chunks(CHUNK_SIZE) {
       buffer[..chunk.len()].copy_from_slice(chunk);
       process(&buffer);
   }
   ```

3. **Arena allocation**: Bulk allocate, bulk free
   ```rust
   struct Arena {
       storage: Vec<u8>,
       offset: usize,
   }

   impl Arena {
       fn alloc(&mut self, size: usize) -> &mut [u8] {
           let ptr = self.offset;
           self.offset += size;
           &mut self.storage[ptr..self.offset]
       }

       fn reset(&mut self) {
           self.offset = 0;  // "Free" everything at once
       }
   }
   ```

4. **Give a large block pages of its own on macOS, and keep only a few** (#8061): macOS's allocator keeps
   freed large blocks in a cache, resident, and a block a `realloc` moved out of is one it does not hand out
   again. A program that built and dropped a 1M-element array once per output (`range(100) | [range(1e6)] |
   length`) peaked at 1,964 MB on an M4 Pro where jq 1.7.1 stays near 50 MB; `heap` counted 34 MB live and
   `vmmap` 1.9 GB in 64 `MALLOC_LARGE (empty)` regions. Linux's glibc unmaps a freed large block and stays flat.

   The binary's macOS allocator (`src/large_alloc.rs`) maps every block of 8 MiB or more with `mmap`. A freed
   one goes into a cache of at most 4 regions and 64 MiB, the least recently freed unmapped first, and the next
   large allocation takes the smallest cached region that holds it. A growth stays in place when the region
   holds it or the next pages can be mapped, and otherwise moves its pages with `mach_vm_remap` (no copy, never
   resident twice). Blocks below 8 MiB go to `malloc`/`free`/`realloc` through one out-of-line call with no stack frame.

   Three designs were measured on the M4 Pro (wall time from layout-seeded A/Bs; details in #8306):
   - growing a large block by a fresh allocation and a copy fixed the issue's program but freed every old block
     into the same cache, so a piped read, a large `sort` and a `shrink_to_fit` peaked higher (a 297 MB pipe:
     301 to 606 MB);
   - mapping every block of 1 MiB or more with no cache returned every page, and paid for it in fresh zero-fill
     faults wherever large blocks churn: up to +59% wall time on a fold that allocates 1 MiB arrays;
   - the cache with a 1 MiB threshold matched main's RSS everywhere but copied each array that grows past
     1 MiB into its mapping (+6-8% on churn); 8 MiB keeps that churn on `malloc`.

   Where a growing block crosses into a mapping, the block it leaves is freed into macOS's cache, resident. Crossing at
   8 MiB left a 4-8 MiB block there, and single-shot programs peaked 4-10% higher (`[range(1e6)] | length` 39 to
   43 MB). A `System` block of 2 MiB or more that grows past 4 MiB therefore moves into an 8 MiB region a step
   early, so the block left behind is at most 4 MiB (one the system allocator's own growth frees too), the step to
   8 MiB stays in place. A shrink stays where it is and gives the rest of its region back to the system: a block that
   stays at 8 MiB or more unmaps it, and one cut back to 2-8 MiB maps fresh pages over it (`MAP_FIXED`), which keeps
   the range reserved for the block's listing. A cached region taken for a smaller fresh block gives the part it does
   not use back too: kept, a 9 MiB block taking a 64 MiB region left 55 MiB of dirty pages resident outside the
   cache's bound (16 such rounds held 1,024 MiB more for 144 MiB live). A block about to grow into it keeps the whole
   region, warm: given back, the issue's `range(10)` program faulted its 32 MiB arrays in afresh on every output
   (+17% cycles). So the memory held that no block uses is the cache (at most 64 MiB) and the tails of blocks that grew
   into a longer cached region and stopped short of its end, below 8 MiB or after growing on in place: at most 32 such
   blocks (the length table's slots), each of at least 4 MiB in a region of at most 64 MiB, 32 × 60 MiB = 1,920 MiB in
   the worst case. 60eda456e, before the review,
   kept every reused region's tail, fresh block or growing, so the same bound applied to both patterns.
   Blocks between 1 and 4 MiB that churn keep macOS's own retention, bounded by its cache.

   **Pages moved by `mach_vm_remap` are invisible until touched.** After the remap and the `munmap` of the source,
   the moved pages are resident but in no page table, so `proc_pid_rusage`'s `ri_phys_footprint`, the resident size
   and `/usr/bin/time`'s maximum RSS all leave them out until something touches them. The call machine's memory
   limit reads the footprint (#8064): a run whose 44 arrays grew by remap read 216 MB while holding about 570 MB and
   finished past a 256 MiB limit unrefused (6 of 200 runs of `tests/jq_cli/i8064.rs`'s object filter; 30 of 30 with
   every growth forced through the remap). `madvise(MADV_WILLNEED)` on the moved range enters the pages again
   (about 130 µs per 8 MiB on an M5 Max, against 470 µs to copy them), and the refusal held in 500 of 500 runs.
   The same blind spot would understate any peak-RSS figure taken of a remapping allocator.

   **Per allocation, and the binary's layout.** Every allocation passes through the allocator, so its common path is a
   compare and a tail call to `malloc`/`free`/`realloc`: a first version set up a stack frame for the rare paths on
   every call (+6.6% instructions on a fold that allocates constantly). The four `GlobalAlloc` methods are also
   `#[inline(never)]`. Inlined, their size checks went into some 16,000 drop sites (+454 KB of text), and fat LTO laid
   the binary out so that unchanged hot code ran slower on Apple cores: `to_entries` on a 10 MB object was 14.3%
   slower on an M4 Pro (7% more cycles on an M5 Max) at the same instruction count, with its hottest function
   (`JsonCursor::text_position`, a rank and select over the index) byte-identical and only at another address. The
   allocator's work was not the cost: a pass-through allocator to `System` measured as main, the allocator's own
   switch (`SUCCINCTLY_DEBUG_PLAIN_REALLOC=1`) in the same binary was as slow, 64-byte function alignment did not
   remove it, and inlining only some of the methods kept it (+7-11%). An A/B of the allocator against its own switch
   therefore misses a cost of this kind; time it against a main build.

   Measured on an M4 Pro at 60eda456e against main d3d490189 (wall time from a layout-seeded A/B over 4 shared
   seeds, 95% CI; peak RSS from `/usr/bin/time -l`):

   | Program                                                        | wall vs main              | peak RSS, main → this |
   |----------------------------------------------------------------|---------------------------|-----------------------|
   | `range(10) \| [range(1e6)] \| length`                          | −15.95 ± 0.15%            | 315 → 40 MB           |
   | `range(100) \| [range(1e6)] \| length`                         |                           | 1,964 → 40 MB         |
   | `yq '.[0]'` over 10 files of 40 MB                             |                           | 1,686 → 326 MB        |
   | `reduce range(2000) as $i (0; . + ([range(40000)] \| length))` | +0.89 ± 0.57%             | 9.1 → 9.1 MB          |
   | `jq -n 1` (startup)                                            | +0.58 ± 0.60%             | 3.1 → 3.2 MB          |
   | `to_entries \| length`, 10 MB object                           | +1.47 ± 1.43% (A/A ±0.94) | 159 → 159 MB          |
   | `tojson \| fromjson`, 7 MB                                     | +0.67 ± 0.49% (A/A ±0.86) | 60.5 → 60.5 MB        |
   | `length` of a 59 MB pipe                                       |                           | 72.6 → 75.2 MB        |
   | `length` of a 297 MB pipe                                      |                           | 73.6 → 77.1 MB        |
   | `join(",")` of 2 million strings, 46 MB                        |                           | 355.9 → 359.2 MB      |
   | `-s 'map(to_entries)'`, 36 MB NDJSON                           |                           | 92.7 → 96.4 MB        |

   The costs taken: +3.6% to +4.8% peak RSS on programs that read one large input whole (the slurp and the two pipes
   above) and +0.9% on the `join`, from the block left in macOS's cache where a growing array crosses into a
   mapping; and one more call per allocation, +0.89 ± 0.57% on the fold of 1 MB arrays. `to_entries` and
   `tojson | fromjson` read +1.47% and +0.67%, within their A/A intervals; startup, the neutral fold, `sort` and the
   other 10 MB rows are within noise.
   `SUCCINCTLY_DEBUG_PLAIN_REALLOC=1` turns the allocator off for an A/B.

---

## False Sharing

When multiple threads access different data on the same cache line, the cache line bounces between cores.

### Problem

```rust
struct Counters {
    thread0_count: u64,  // Both in same cache line!
    thread1_count: u64,
}

// Thread 0 and Thread 1 constantly invalidate each other's cache
```

### Solution

Pad to cache line boundaries:

```rust
#[repr(C, align(64))]
struct PaddedCounter {
    count: u64,
    _padding: [u8; 56],
}

struct Counters {
    thread0: PaddedCounter,  // Own cache line
    thread1: PaddedCounter,  // Own cache line
}
```

---

## Usage in Succinctly

| Technique              | Location           | Purpose                    | Impact        |
|------------------------|--------------------|----------------------------|---------------|
| Cache-aligned L1L2     | `bits/rank.rs`     | Rank directory             | 3-4% faster   |
| Packed u128 entries    | `bits/rank.rs`     | Reduce memory footprint    | ~25% overhead |
| Dual select methods    | `bits/select.rs`   | Adapt to access pattern    | 3.1x seq      |
| Lightweight index      | `dsv/index_*.rs`   | Simpler = cache-friendly   | 5-9x faster   |
| Zero-copy iteration    | `json/light.rs`    | Avoid allocations          | Varies        |

**Key insight from DSV optimization**: The "heavyweight" BitVec with 3-level RankDirectory was 5-9x slower than a simple cumulative array despite being theoretically optimal. Cache behavior matters more than asymptotic complexity for practical sizes.

**Key insight from the JSON identity writer (#2720)**: `succinctly jq .` materialized every
field of an object -- a 144-byte `DocumentField` per field, each value decoded up front -- before
writing the first one, so a 2 MB object with 158,981 fields built a 22.9 MB `Vec` (grown by
doubling, ~45 MB of realloc copies) to print 2 MB. Instruction counts undersold the cost: the
list was half of the print's `Ir`, but streaming the fields off one key-only validation walk
instead cut `Ir` by only 3-7% while cutting wall-clock by **29%** on a 7950X (`wide`) and 15%
(`users`), and 5% on an M4 Pro (`users`) -- the rest was allocation and cache traffic that
`cachegrind` does not charge. Materialize only what has to be in hand before the first byte is
written (`-S` needs every key; a repeated key changes an earlier field's value); stream the rest.

---

## Key Lessons

1. **Cache misses dominate**: A single cache miss costs ~100 cycles
2. **Alignment matters**: Cross-boundary access doubles memory traffic
3. **Sequential wins**: Hardware prefetcher handles sequential access well
4. **Simpler is often faster**: Complex data structures have cache overhead
5. **Measure, don't assume**: Theoretical efficiency ≠ practical performance

---

## See Also

- [Access Patterns](access-patterns.md) — sequential vs random access performance
- [Zero-Copy Techniques](zero-copy.md) — reducing allocations and copies

## References

- Drepper, U. "What Every Programmer Should Know About Memory" (2007)
- Fog, A. "Optimizing Software in C++" - Memory access chapter
- Hennessy & Patterson "Computer Architecture: A Quantitative Approach"
- Intel "64 and IA-32 Architectures Optimization Reference Manual"
- Lemire, D. "Memory Bandwidth" blog posts
